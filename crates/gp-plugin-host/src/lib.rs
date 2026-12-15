//! Host side of the GP Studio plugin system.
//!
//! Layout on disk:
//!
//! ```text
//! plugins/
//!   note-counter/
//!     plugin.json
//!     gp_note_counter.dll
//! ```
//!
//! The host reads `plugin.json`, validates it, loads the library and keeps it
//! resident. Invocations run on a worker thread with a timeout, so a slow or
//! hung plugin can be dropped without freezing the UI. Every failure is
//! reported per plugin; one broken plugin never blocks the others.

use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use gp_plugin_api::{
    symbols, DocumentInfo, InvokeRequest, InvokeResponse, PluginManifest, Report, ABI_VERSION,
    MANIFEST_FILE,
};
use libloading::Library;

/// Hard cap on a plugin's JSON response, in bytes. Anything larger is rejected
/// so a runaway plugin cannot exhaust host memory.
pub const MAX_RESPONSE_BYTES: usize = 1 << 20;
/// Cap on a single report line and on the number of sections/lines rendered.
pub const MAX_LINE_CHARS: usize = 400;
pub const MAX_SECTIONS: usize = 32;
pub const MAX_LINES_PER_SECTION: usize = 200;
/// Default invocation budget.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy)]
struct PluginApi {
    abi_version: unsafe extern "C" fn() -> u32,
    manifest: unsafe extern "C" fn() -> *const c_char,
    invoke: unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_char,
    free_string: unsafe extern "C" fn(*mut c_char),
}

// Function pointers are plain addresses; the host serializes calls per plugin.
unsafe impl Send for PluginApi {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginState {
    /// Loaded and callable.
    Ready,
    /// Manifest rejected; `reason` explains why.
    Invalid(String),
    /// A previous call failed or timed out; not called again this session.
    Faulted(String),
}

impl PluginState {
    pub fn is_ready(&self) -> bool {
        matches!(self, PluginState::Ready)
    }

    pub fn label(&self) -> &str {
        match self {
            PluginState::Ready => "就绪",
            PluginState::Invalid(_) => "不可用",
            PluginState::Faulted(_) => "已停用",
        }
    }
}

/// One plugin found in the plugins directory.
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
    pub state: PluginState,
    api: Option<PluginApi>,
    /// Kept alive for as long as the API pointers are used.
    _library: Option<Library>,
}

impl InstalledPlugin {
    pub fn id(&self) -> &str {
        &self.manifest.id
    }

    pub fn supports(&self, command: &str) -> bool {
        self.manifest.commands.iter().any(|c| c == command)
    }
}

/// Discovers and invokes plugins from a directory.
pub struct PluginHost {
    root: PathBuf,
    plugins: Vec<InstalledPlugin>,
}

impl PluginHost {
    /// Scan `root`, keep going past broken plugins.
    pub fn scan(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let mut plugins = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                plugins.push(load_plugin(&dir));
            }
        }
        Self { root, plugins }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn plugins(&self) -> &[InstalledPlugin] {
        &self.plugins
    }

    pub fn plugins_mut(&mut self) -> &mut [InstalledPlugin] {
        &mut self.plugins
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Rescan from disk. Loaded libraries stay alive until the old host is
    /// dropped, which is fine because each scan builds a fresh set.
    pub fn reload(&mut self) {
        *self = Self::scan(self.root.clone());
    }

    pub fn find(&self, id: &str) -> Option<&InstalledPlugin> {
        self.plugins.iter().find(|p| p.id() == id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut InstalledPlugin> {
        self.plugins.iter_mut().find(|p| p.id() == id)
    }

    /// Call one plugin command and return its report.
    pub fn invoke(
        &mut self,
        id: &str,
        command: &str,
        document: Option<DocumentInfo>,
        options: serde_json::Value,
    ) -> Result<Report, String> {
        self.invoke_with_timeout(id, command, document, options, DEFAULT_TIMEOUT)
    }

    pub fn invoke_with_timeout(
        &mut self,
        id: &str,
        command: &str,
        document: Option<DocumentInfo>,
        options: serde_json::Value,
        timeout: Duration,
    ) -> Result<Report, String> {
        let plugin = self
            .find_mut(id)
            .ok_or_else(|| format!("找不到插件 {id}"))?;
        if let PluginState::Invalid(reason) | PluginState::Faulted(reason) = &plugin.state {
            return Err(format!("插件 {} 不可用：{reason}", plugin.manifest.name));
        }
        if !plugin.supports(command) {
            return Err(format!(
                "插件 {} 不支持命令 {command}（可用：{}）",
                plugin.manifest.name,
                plugin.manifest.commands.join(", ")
            ));
        }
        let api = plugin.api.ok_or_else(|| "插件未加载".to_string())?;
        let name = plugin.manifest.name.clone();

        let request = InvokeRequest {
            api: ABI_VERSION,
            command: command.to_string(),
            document,
            options,
        };
        let payload = serde_json::to_string(&request).map_err(|e| format!("请求序列化失败：{e}"))?;

        // Run on a worker thread so a hung plugin cannot freeze the caller. The
        // thread is detached on timeout; the plugin is faulted and never called
        // again in this session.
        let command_owned = command.to_string();
        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        std::thread::Builder::new()
            .name(format!("gp-plugin-{id}"))
            .spawn(move || {
                let result = unsafe { call_raw(api, &command_owned, &payload) };
                let _ = tx.send(result);
            })
            .map_err(|e| format!("无法创建插件线程：{e}"))?;

        let raw = match rx.recv_timeout(timeout) {
            Ok(Ok(json)) => json,
            Ok(Err(e)) => {
                if let Some(p) = self.find_mut(id) {
                    p.state = PluginState::Faulted(e.clone());
                }
                return Err(e);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let msg = format!("插件 {name} 超过 {} ms 未返回，已停用", timeout.as_millis());
                if let Some(p) = self.find_mut(id) {
                    p.state = PluginState::Faulted(msg.clone());
                }
                return Err(msg);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let msg = format!("插件 {name} 调用线程异常结束");
                if let Some(p) = self.find_mut(id) {
                    p.state = PluginState::Faulted(msg.clone());
                }
                return Err(msg);
            }
        };

        if raw.len() > MAX_RESPONSE_BYTES {
            let msg = format!("插件响应过大（{} 字节）", raw.len());
            if let Some(p) = self.find_mut(id) {
                p.state = PluginState::Faulted(msg.clone());
            }
            return Err(msg);
        }

        let response: InvokeResponse =
            serde_json::from_str(&raw).map_err(|e| format!("插件响应不是合法 JSON：{e}"))?;
        if !response.ok {
            return Err(response.error.unwrap_or_else(|| "插件返回失败但没有说明".into()));
        }
        Ok(response.report.map(sanitize).unwrap_or_default())
    }
}

/// Keep the report bounded so a plugin cannot stall the UI with megabytes of
/// text or a single enormous line.
pub fn sanitize(mut report: Report) -> Report {
    report.title = truncate(&report.title, MAX_LINE_CHARS);
    report.sections.truncate(MAX_SECTIONS);
    for section in &mut report.sections {
        section.heading = truncate(&section.heading, MAX_LINE_CHARS);
        section.lines.truncate(MAX_LINES_PER_SECTION);
        for line in &mut section.lines {
            *line = truncate(line, MAX_LINE_CHARS);
        }
    }
    report
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

unsafe fn call_raw(api: PluginApi, command: &str, payload: &str) -> Result<String, String> {
    let command = CString::new(command).map_err(|_| "命令包含 NUL".to_string())?;
    let payload = CString::new(payload).map_err(|_| "请求包含 NUL".to_string())?;
    let out = (api.invoke)(command.as_ptr(), payload.as_ptr());
    if out.is_null() {
        return Err("插件返回空指针".to_string());
    }
    let text = CStr::from_ptr(out).to_string_lossy().into_owned();
    (api.free_string)(out);
    Ok(text)
}

fn load_plugin(dir: &Path) -> InstalledPlugin {
    let manifest_path = dir.join(MANIFEST_FILE);
    let fallback = PluginManifest {
        id: dir
            .file_name()
            .map(|n| n.to_string_lossy().replace(' ', "-"))
            .unwrap_or_else(|| "unknown".into()),
        name: dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unknown".into()),
        version: "?".into(),
        api: ABI_VERSION,
        library: String::new(),
        description: String::new(),
        author: String::new(),
        commands: Vec::new(),
    };

    let manifest = match std::fs::read_to_string(&manifest_path) {
        Ok(text) => match serde_json::from_str::<PluginManifest>(&text) {
            Ok(m) => m,
            Err(e) => {
                return InstalledPlugin {
                    manifest: fallback,
                    dir: dir.to_path_buf(),
                    state: PluginState::Invalid(format!("{MANIFEST_FILE} 解析失败：{e}")),
                    api: None,
                    _library: None,
                }
            }
        },
        Err(e) => {
            return InstalledPlugin {
                manifest: fallback,
                dir: dir.to_path_buf(),
                state: PluginState::Invalid(format!("读取 {MANIFEST_FILE} 失败：{e}")),
                api: None,
                _library: None,
            }
        }
    };

    if let Err(reason) = manifest.validate() {
        return InstalledPlugin {
            manifest,
            dir: dir.to_path_buf(),
            state: PluginState::Invalid(reason),
            api: None,
            _library: None,
        };
    }

    let library_path = dir.join(&manifest.library);
    let library = match unsafe { Library::new(&library_path) } {
        Ok(lib) => lib,
        Err(e) => {
            return InstalledPlugin {
                manifest,
                dir: dir.to_path_buf(),
                state: PluginState::Invalid(format!("加载 {} 失败：{e}", library_path.display())),
                api: None,
                _library: None,
            }
        }
    };

    let api = unsafe { read_api(&library) };
    let (api, manifest, state) = match api {
        Ok(api) => {
            let declared = unsafe { (api.abi_version)() };
            if declared != ABI_VERSION {
                (
                    None,
                    manifest,
                    PluginState::Invalid(format!("插件 ABI {declared} 与宿主 {ABI_VERSION} 不一致")),
                )
            } else {
                // The library carries its own manifest; it has to agree with the
                // one on disk before the host trusts either of them.
                match unsafe { read_library_manifest(&api) } {
                    Ok(embedded) => match reconcile_manifest(&manifest, embedded) {
                        Ok(reconciled) => (Some(api), reconciled, PluginState::Ready),
                        Err(reason) => (None, manifest, PluginState::Invalid(reason)),
                    },
                    Err(reason) => (None, manifest, PluginState::Invalid(reason)),
                }
            }
        }
        Err(e) => (None, manifest, PluginState::Invalid(e)),
    };

    InstalledPlugin {
        manifest,
        dir: dir.to_path_buf(),
        state,
        api,
        _library: if api.is_some() { Some(library) } else { None },
    }
}

/// Read the manifest the library declares through `gp_plugin_manifest`.
///
/// The SDK caches that string for the process lifetime, so the host copies the
/// text and must never free the pointer.
unsafe fn read_library_manifest(api: &PluginApi) -> Result<PluginManifest, String> {
    let ptr = (api.manifest)();
    if ptr.is_null() {
        return Err("gp_plugin_manifest 返回空指针".to_string());
    }
    let text = CStr::from_ptr(ptr).to_string_lossy().into_owned();
    serde_json::from_str::<PluginManifest>(&text)
        .map_err(|e| format!("库内 manifest 不是合法 JSON：{e}"))
}

/// Cross-check `plugin.json` against the manifest baked into the library.
///
/// Identity and file name must match exactly, otherwise the host cannot tell
/// which plugin it is about to call and refuses to call it at all.
///
/// Commands are resolved strictly: an empty `plugin.json` list falls back to
/// the library, and any non-empty disagreement is an error. Merging the two
/// would either advertise a command the code does not implement (runtime
/// failure) or hide one the user declared (silent feature loss); a visible
/// `Invalid` is the safer outcome for both.
fn reconcile_manifest(
    declared: &PluginManifest,
    embedded: PluginManifest,
) -> Result<PluginManifest, String> {
    if declared.id != embedded.id {
        return Err(format!(
            "库内 manifest 的 id「{}」与 {MANIFEST_FILE} 的「{}」不一致",
            embedded.id, declared.id
        ));
    }
    if declared.library != embedded.library {
        return Err(format!(
            "库内 manifest 的 library「{}」与 {MANIFEST_FILE} 的「{}」不一致",
            embedded.library, declared.library
        ));
    }
    let mut merged = declared.clone();
    if merged.commands.is_empty() {
        merged.commands = embedded.commands;
    } else if !embedded.commands.is_empty() && embedded.commands != merged.commands {
        return Err(format!(
            "库内 manifest 的 commands（{}）与 {MANIFEST_FILE}（{}）不一致",
            embedded.commands.join(", "),
            merged.commands.join(", ")
        ));
    }
    Ok(merged)
}

unsafe fn read_api(library: &Library) -> Result<PluginApi, String> {
    let abi_version = *library
        .get::<unsafe extern "C" fn() -> u32>(symbols::ABI_VERSION)
        .map_err(|e| format!("缺少 gp_plugin_abi_version：{e}"))?;
    let manifest = *library
        .get::<unsafe extern "C" fn() -> *const c_char>(symbols::MANIFEST)
        .map_err(|e| format!("缺少 gp_plugin_manifest：{e}"))?;
    let invoke = *library
        .get::<unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_char>(symbols::INVOKE)
        .map_err(|e| format!("缺少 gp_plugin_invoke：{e}"))?;
    let free_string = *library
        .get::<unsafe extern "C" fn(*mut c_char)>(symbols::FREE_STRING)
        .map_err(|e| format!("缺少 gp_plugin_free_string：{e}"))?;
    Ok(PluginApi { abi_version, manifest, invoke, free_string })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gp-plugin-host-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_manifest(root: &Path, dir: &str, body: &str) {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(MANIFEST_FILE), body).unwrap();
    }

    #[test]
    fn scanning_reports_bad_manifests_without_panicking() {
        let root = temp_root("scan");
        write_manifest(&root, "broken-json", "{ not json");
        write_manifest(
            &root,
            "bad-api",
            r#"{"id":"a.b","name":"A","version":"1","api":99,"library":"a.dll","commands":["x"]}"#,
        );
        write_manifest(
            &root,
            "missing-lib",
            r#"{"id":"a.c","name":"C","version":"1","api":1,"library":"nope.dll","commands":["x"]}"#,
        );
        let host = PluginHost::scan(&root);
        assert_eq!(host.plugins().len(), 3);
        assert!(host.plugins().iter().all(|p| matches!(p.state, PluginState::Invalid(_))));
        assert!(host.find("nothing").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invoking_unknown_or_unavailable_plugin_is_a_clean_error() {
        let root = temp_root("invoke");
        write_manifest(
            &root,
            "bad",
            r#"{"id":"a.bad","name":"Bad","version":"1","api":99,"library":"a.dll","commands":["x"]}"#,
        );
        let mut host = PluginHost::scan(&root);
        assert!(host.invoke("missing", "analyze", None, serde_json::Value::Null).is_err());
        let err = host.invoke("a.bad", "analyze", None, serde_json::Value::Null).unwrap_err();
        assert!(err.contains("不可用"), "unexpected error: {err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_are_bounded_before_reaching_the_ui() {
        let long = "x".repeat(MAX_LINE_CHARS + 50);
        let mut report = Report::new("t");
        for i in 0..(MAX_SECTIONS + 5) {
            let lines: Vec<String> = (0..(MAX_LINES_PER_SECTION + 5)).map(|_| long.clone()).collect();
            report = report.section(format!("s{i}"), lines);
        }
        let clean = sanitize(report);
        assert_eq!(clean.sections.len(), MAX_SECTIONS);
        assert_eq!(clean.sections[0].lines.len(), MAX_LINES_PER_SECTION);
        assert!(clean.sections[0].lines[0].chars().count() <= MAX_LINE_CHARS);
        assert!(clean.sections[0].lines[0].ends_with('…'));
    }

    fn manifest_for(id: &str, library: &str, commands: &[&str]) -> PluginManifest {
        PluginManifest {
            id: id.into(),
            name: "Fixture".into(),
            version: "0.1.0".into(),
            api: ABI_VERSION,
            library: library.into(),
            description: String::new(),
            author: String::new(),
            commands: commands.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn manifest_reconciliation_is_strict_about_identity_and_commands() {
        let declared = manifest_for("a.b", "a.dll", &["analyze"]);
        let same = reconcile_manifest(&declared, declared.clone()).unwrap();
        assert_eq!(same, declared);

        let wrong_id = manifest_for("a.other", "a.dll", &["analyze"]);
        let err = reconcile_manifest(&declared, wrong_id).unwrap_err();
        assert!(err.contains("id") && err.contains("a.other"), "{err}");

        let wrong_library = manifest_for("a.b", "b.dll", &["analyze"]);
        let err = reconcile_manifest(&declared, wrong_library).unwrap_err();
        assert!(err.contains("library") && err.contains("b.dll"), "{err}");

        let extra_command = manifest_for("a.b", "a.dll", &["analyze", "export"]);
        let err = reconcile_manifest(&declared, extra_command).unwrap_err();
        assert!(err.contains("commands") && err.contains("export"), "{err}");

        // Nothing declared on disk: the library's own list wins.
        let empty = manifest_for("a.b", "a.dll", &[]);
        let merged = reconcile_manifest(&empty, declared.clone()).unwrap();
        assert_eq!(merged.commands, vec!["analyze".to_string()]);
    }

    /// Release artifacts of the example plugins. Tests that need a real shared
    /// library skip loudly when the artifacts are missing, so a debug-only CI
    /// run does not report a false regression.
    fn workspace_dll(file: &str) -> Option<PathBuf> {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
        let dll = workspace.join("target").join("release").join(file);
        dll.is_file().then_some(dll)
    }

    #[test]
    fn scanning_rejects_a_library_manifest_that_disagrees_with_plugin_json() {
        let Some(dll) = workspace_dll("gp_note_counter.dll") else {
            eprintln!(
                "跳过库内 manifest 校验测试：缺少 target/release/gp_note_counter.dll，+                 先运行 cargo build --release --offline -p gp-plugin-note-counter"
            );
            return;
        };
        let root = temp_root("embedded");
        let dir = root.join("note-counter");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(&dll, dir.join("gp_note_counter.dll")).unwrap();
        let body = serde_json::json!({
            "id": "studio.gp.wrong-id",
            "name": "音符统计",
            "version": "0.1.0",
            "api": ABI_VERSION,
            "library": "gp_note_counter.dll",
            "commands": ["analyze"],
        })
        .to_string();
        std::fs::write(dir.join(MANIFEST_FILE), body).unwrap();

        let host = PluginHost::scan(&root);
        assert_eq!(host.plugins().len(), 1);
        match &host.plugins()[0].state {
            PluginState::Invalid(reason) => {
                assert!(reason.contains("id"), "原因应指出 id 不一致：{reason}");
                assert!(reason.contains("studio.gp.wrong-id"), "{reason}");
            }
            other => panic!("库内 manifest 与 plugin.json 的 id 不一致时应为 Invalid，实际 {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
