//! Rust SDK for GP Studio plugins.
//!
//! Implement [Plugin], then export it with [export_plugin!]. The macro emits the
//! four C symbols the host looks for, converts JSON in both directions, and
//! turns panics into error responses instead of tearing down the host.
//!
//! ```ignore
//! use gp_plugin_sdk::{export_plugin, InvokeRequest, InvokeResponse, Plugin, PluginManifest, Report};
//!
//! struct Counter;
//!
//! impl Plugin for Counter {
//!     fn manifest(&self) -> PluginManifest {
//!         PluginManifest {
//!             id: "studio.gp.counter".into(),
//!             name: "Note counter".into(),
//!             version: "0.1.0".into(),
//!             api: gp_plugin_sdk::ABI_VERSION,
//!             library: "gp_counter.dll".into(),
//!             description: "Counts notes per track".into(),
//!             author: "you".into(),
//!             commands: vec!["analyze".into()],
//!         }
//!     }
//!
//!     fn invoke(&self, req: &InvokeRequest) -> InvokeResponse {
//!         let doc = req.document.clone().unwrap_or_default();
//!         InvokeResponse::report(
//!             Report::new("Notes").section(
//!                 "Tracks",
//!                 doc.tracks.iter().map(|t| format!("{}: {}", t.name, t.note_count)),
//!             ),
//!         )
//!     }
//! }
//!
//! export_plugin!(|| -> Box<dyn Plugin> { Box::new(Counter) });
//! ```

pub use gp_plugin_api::*;

/// Implement this trait and export the value with [export_plugin!].
///
/// `invoke` must be cheap: the host calls it on a worker thread with a timeout.
pub trait Plugin: Send {
    /// Metadata the host reads before calling [Plugin::invoke].
    fn manifest(&self) -> PluginManifest;

    /// Handle one command. Return [InvokeResponse::failure] for user-facing
    /// errors instead of panicking; panics are caught, but the message is lost.
    fn invoke(&self, request: &InvokeRequest) -> InvokeResponse;
}

/// Convenience for plugins that only produce a text report.
pub fn report_response(
    title: impl Into<String>,
    sections: impl IntoIterator<Item = (String, Vec<String>)>,
) -> InvokeResponse {
    let mut report = Report::new(title);
    for (heading, lines) in sections {
        report = report.section(heading, lines);
    }
    InvokeResponse::report(report)
}

/// Turn a fallible report into a response, mapping the error to a failure.
pub fn fallible(result: Result<Report, impl std::fmt::Display>) -> InvokeResponse {
    match result {
        Ok(report) => InvokeResponse::report(report),
        Err(e) => InvokeResponse::failure(e.to_string()),
    }
}

/// Emit the C ABI symbols for a plugin.
///
/// The argument must evaluate to `Box<dyn Plugin>`; it is called once, lazily.
#[macro_export]
macro_rules! export_plugin {
    ($factory:expr) => {
        fn __gp_sdk_instance() -> &'static $crate::__private::PluginBox {
            static INSTANCE: $crate::__private::OnceLock<$crate::__private::PluginBox> =
                $crate::__private::OnceLock::new();
            INSTANCE.get_or_init(|| {
                let factory = $factory;
                $crate::__private::PluginBox::new(factory())
            })
        }

        #[no_mangle]
        pub extern "C" fn gp_plugin_abi_version() -> u32 {
            $crate::ABI_VERSION
        }

        #[no_mangle]
        pub extern "C" fn gp_plugin_manifest() -> *const ::core::ffi::c_char {
            $crate::__private::manifest_ptr(__gp_sdk_instance())
        }

        /// # Safety
        /// Both pointers must be valid, NUL-terminated UTF-8 strings owned by the
        /// host for the duration of the call. Free the result with
        /// `gp_plugin_free_string`.
        #[no_mangle]
        pub unsafe extern "C" fn gp_plugin_invoke(
            command: *const ::core::ffi::c_char,
            payload: *const ::core::ffi::c_char,
        ) -> *mut ::core::ffi::c_char {
            $crate::__private::invoke(__gp_sdk_instance(), command, payload)
        }

        /// # Safety
        /// `ptr` must come from `gp_plugin_invoke` and not be freed twice.
        #[no_mangle]
        pub unsafe extern "C" fn gp_plugin_free_string(ptr: *mut ::core::ffi::c_char) {
            $crate::__private::free_string(ptr)
        }
    };
}

/// Implementation details used by [export_plugin!]. Not a stable API.
#[doc(hidden)]
pub mod __private {
    pub use std::ffi::{c_char, CStr, CString};
    pub use std::sync::OnceLock;

    use super::{InvokeRequest, InvokeResponse, Plugin};

    /// Makes `Box<dyn Plugin>` storable in a `OnceLock`.
    pub struct PluginBox(Box<dyn Plugin>);

    // The host never calls two invocations of the same plugin concurrently.
    unsafe impl Sync for PluginBox {}

    impl PluginBox {
        pub fn new(plugin: Box<dyn Plugin>) -> Self {
            Self(plugin)
        }

        pub fn get(&self) -> &dyn Plugin {
            &*self.0
        }
    }

    /// The JSON is cached in a process-wide `OnceLock`, so only the first call
    /// touches `instance`; later calls return the same pointer. That is why the
    /// parameter does not need to outlive the call.
    pub fn manifest_ptr(instance: &PluginBox) -> *const c_char {
        static JSON: OnceLock<CString> = OnceLock::new();
        let json = JSON.get_or_init(|| {
            let manifest = instance.get().manifest();
            let text = serde_json::to_string(&manifest).unwrap_or_else(|_| "{}".to_string());
            CString::new(text).unwrap_or_else(|_| CString::new("{}").unwrap())
        });
        json.as_ptr()
    }

    pub unsafe fn invoke(
        instance: &PluginBox,
        command: *const c_char,
        payload: *const c_char,
    ) -> *mut c_char {
        let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let command = if command.is_null() {
                return InvokeResponse::failure("缺少 command");
            } else {
                match CStr::from_ptr(command).to_str() {
                    Ok(s) => s.to_string(),
                    Err(_) => return InvokeResponse::failure("command 不是合法 UTF-8"),
                }
            };
            let request = if payload.is_null() {
                InvokeRequest::new(command, None)
            } else {
                let text = match CStr::from_ptr(payload).to_str() {
                    Ok(s) => s,
                    Err(_) => return InvokeResponse::failure("payload 不是合法 UTF-8"),
                };
                match serde_json::from_str::<InvokeRequest>(text) {
                    Ok(mut req) => {
                        req.command = command;
                        req
                    }
                    Err(e) => return InvokeResponse::failure(format!("请求 JSON 解析失败：{e}")),
                }
            };
            let manifest = instance.get().manifest();
            if !manifest.commands.is_empty() && !manifest.commands.iter().any(|c| *c == request.command) {
                return InvokeResponse::failure(format!(
                    "插件不支持命令 {}，可用：{}",
                    request.command,
                    manifest.commands.join(", ")
                ));
            }
            instance.get().invoke(&request)
        }))
        .unwrap_or_else(|_| InvokeResponse::failure("插件内部 panic"));

        let text = serde_json::to_string(&response)
            .unwrap_or_else(|_| r#"{"ok":false,"error":"无法序列化响应"}"#.to_string());
        CString::new(text).map(|c| c.into_raw()).unwrap_or(std::ptr::null_mut())
    }

    pub unsafe fn free_string(ptr: *mut c_char) {
        if !ptr.is_null() {
            drop(CString::from_raw(ptr));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Plugin for Echo {
        fn manifest(&self) -> PluginManifest {
            PluginManifest {
                id: "test.echo".into(),
                name: "Echo".into(),
                version: "0.1.0".into(),
                api: ABI_VERSION,
                library: "echo.dll".into(),
                description: String::new(),
                author: String::new(),
                commands: vec!["echo".into()],
            }
        }

        fn invoke(&self, request: &InvokeRequest) -> InvokeResponse {
            report_response("Echo", [(request.command.clone(), vec![request.options.to_string()])])
        }
    }

    struct Panic;

    impl Plugin for Panic {
        fn manifest(&self) -> PluginManifest {
            Echo.manifest()
        }

        fn invoke(&self, _request: &InvokeRequest) -> InvokeResponse {
            panic!("boom");
        }
    }

    fn call(plugin: Box<dyn Plugin>, command: &str, payload: Option<&str>) -> InvokeResponse {
        let boxed = __private::PluginBox::new(plugin);
        // SAFETY: pointers live for the duration of the call and the response is
        // copied out before being freed.
        unsafe {
            let cmd = std::ffi::CString::new(command).unwrap();
            let body = payload.map(|p| std::ffi::CString::new(p).unwrap());
            let out = __private::invoke(
                &boxed,
                cmd.as_ptr(),
                body.as_ref().map(|b| b.as_ptr()).unwrap_or(std::ptr::null()),
            );
            let text = std::ffi::CStr::from_ptr(out).to_str().unwrap().to_string();
            __private::free_string(out);
            serde_json::from_str(&text).unwrap()
        }
    }

    #[test]
    fn round_trips_requests_and_rejects_unknown_commands() {
        let ok = call(Box::new(Echo), "echo", Some(r#"{"api":1,"command":"echo","options":{"a":1}}"#));
        assert!(ok.ok, "{ok:?}");
        assert_eq!(ok.report.unwrap().sections[0].heading, "echo");

        let bad = call(Box::new(Echo), "nope", None);
        assert!(!bad.ok);
        assert!(bad.error.unwrap().contains("不支持命令"));
    }

    #[test]
    fn panics_become_failures_instead_of_unwinding_the_host() {
        let resp = call(Box::new(Panic), "echo", None);
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap(), "插件内部 panic");
    }

    #[test]
    fn malformed_payload_is_reported_not_panicked() {
        let resp = call(Box::new(Echo), "echo", Some("{broken"));
        assert!(!resp.ok);
        assert!(resp.error.unwrap().contains("解析失败"));
    }

    #[test]
    fn manifest_pointer_holds_valid_json_at_the_current_abi_version() {
        let boxed = __private::PluginBox::new(Box::new(Echo));
        let ptr = __private::manifest_ptr(&boxed);
        assert!(!ptr.is_null(), "manifest 指针为空");
        // SAFETY: the SDK caches the string for the process lifetime and hands
        // out a pointer to it; we only read it.
        let text = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().unwrap();
        let manifest: PluginManifest = serde_json::from_str(text).unwrap();
        assert_eq!(manifest.api, ABI_VERSION);
        assert_eq!(manifest.id, "test.echo");
        assert_eq!(manifest.library, "echo.dll");
        assert_eq!(manifest.commands, vec!["echo".to_string()]);
        assert!(manifest.validate().is_ok(), "{:?}", manifest.validate().unwrap_err());

        // Repeated calls must return the same cached pointer, not a new string.
        assert_eq!(ptr, __private::manifest_ptr(&boxed));
    }
}
