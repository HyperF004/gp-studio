//! Per-session loopback bridge. Only the UI thread accesses the document.
use crate::{
    mcp_protocol::{endpoint, validate},
    GpStudio,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value as V};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};
type Reply = Sender<Result<V>>;
struct Request {
    name: String,
    args: V,
    reply: Reply,
    at: Instant,
}
struct Session {
    rx: Receiver<Request>,
    stop: Arc<AtomicBool>,
    port: u16,
    path: std::path::PathBuf,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(
            &([127, 0, 0, 1], self.port).into(),
            Duration::from_millis(100),
        );
        {
            let path = &self.path;
            if fs::read(path)
                .ok()
                .and_then(|v| serde_json::from_slice::<V>(&v).ok())
                .is_some_and(|v| v["port"] == self.port)
            {
                let _ = fs::remove_file(path);
            }
        }
    }
}
fn serve(
    stream: &mut TcpStream,
    token: &str,
    tx: &mpsc::SyncSender<Request>,
    ctx: &egui::Context,
) -> Result<V> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    BufReader::new(stream.take(crate::mcp_protocol::MAX_REQUEST as u64)).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "Incomplete request or over 8 MiB");
    let v: V = serde_json::from_str(&line)?;
    ensure!(v["token"] == token, "Invalid session");
    let (reply, rx) = mpsc::channel();
    tx.try_send(Request {
        name: v["name"].as_str().context("No name")?.into(),
        args: v["args"].clone(),
        reply,
        at: Instant::now(),
    })
    .map_err(|_| anyhow::anyhow!("Studio busy"))?;
    ctx.request_repaint();
    rx.recv_timeout(Duration::from_secs(175))
        .context("操作超时或连接已关闭，请查询当前状态")?
}
impl Session {
    fn start(ctx: egui::Context) -> Result<Self> {
        Self::start_at(ctx, endpoint()?)
    }
    fn start_at(ctx: egui::Context, path: std::path::PathBuf) -> Result<Self> {
        fs::create_dir_all(path.parent().unwrap())?;
        if let Some(port) = fs::read(&path)
            .ok()
            .and_then(|v| serde_json::from_slice::<V>(&v).ok())
            .and_then(|v| v["port"].as_u64())
        {
            ensure!(
                TcpStream::connect_timeout(
                    &([127, 0, 0, 1], port as u16).into(),
                    Duration::from_millis(200)
                )
                .is_err(),
                "已有窗口启用了 MCP"
            );
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("{e}"))?;
        let token = format!("{:032x}", u128::from_le_bytes(random));
        let mut opts = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.create(true)
            .truncate(true)
            .write(true)
            .open(&path)?
            .write_all(json!({"port":port,"token":token}).to_string().as_bytes())?;
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stopped.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = incoming else { break };
                let v = match serve(&mut stream, &token, &tx, &ctx) {
                    Ok(v) => json!({"result":v}),
                    Err(e) => json!({"error":format!("{e:#}")}),
                };
                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                let _ = writeln!(stream, "{v}");
            }
        });
        Ok(Self {
            rx,
            stop,
            port,
            path,
        })
    }
}
struct Loading {
    revision: u64,
    importing: bool,
    result: Receiver<Result<crate::score::LoadedDoc>>,
}
#[derive(Default)]
pub(crate) struct Bridge {
    session: Option<Session>,
    write: bool,
    error: String,
    last: String,
    pub revision: u64,
    pending: Option<Reply>,
    loading: Option<Loading>,
}
impl Bridge {
    pub fn panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("智能体 MCP");
        ui.add_space(12.);
        ui.label("连接本机智能体到当前窗口。每次启动默认关闭，请只连接受信任的客户端。");
        ui.add_space(8.);
        ui.horizontal(|ui| {
            if self.session.is_some() {
                if ui.button("断开连接").clicked() {
                    self.session = None;
                    self.write = false;
                }
            } else if ui.button("启用本次连接").clicked() {
                self.error.clear();
                match Session::start(ui.ctx().clone()) {
                    Ok(s) => self.session = Some(s),
                    Err(e) => self.error = e.to_string(),
                }
            }
            ui.add_enabled(
                self.session.is_some(),
                egui::Checkbox::new(&mut self.write, "允许修改设置、控制播放与编辑乐谱"),
            );
        });
        ui.label(
            "只读模式可查看当前乐谱与设置。开启编辑后，同一系统用户下的本地程序也能操作此窗口。",
        );
        ui.label("允许修改后可按路径打开乐谱或另存新文件，不能覆盖已有文件。断开连接不会撤销已开始的操作。");
        if !self.error.is_empty() {
            ui.colored_label(egui::Color32::LIGHT_RED, &self.error);
        }
        if !self.last.is_empty() {
            ui.label(format!("最近调用   {}", self.last));
        }
        ui.add_space(16.);
        ui.separator();
        ui.add_space(10.);
        ui.label("客户端配置  ·  stdio");
        if let Ok(exe) = std::env::current_exe() {
            let path = exe.with_file_name(if cfg!(windows) {
                "gp-studio-mcp.exe"
            } else {
                "gp-studio-mcp"
            });
            let config = json!({"mcpServers":{"gp-studio":{"command":path}}});
            ui.monospace(path.display().to_string());
            ui.horizontal(|ui| {
                if ui.button("复制 JSON 配置").clicked() {
                    ui.ctx()
                        .copy_text(serde_json::to_string_pretty(&config).unwrap());
                }
                if ui.button("复制 Codex 配置").clicked() {
                    ui.ctx().copy_text(format!(
                        "[mcp_servers.gp-studio]\ncommand = {}",
                        json!(path)
                    ));
                }
            });
        }
    }
}
impl GpStudio {
    fn revision(&self) -> String {
        format!("{}-{}", std::process::id(), self.mcp.revision)
    }
    pub(crate) fn poll_mcp(&mut self, ctx: &egui::Context) {
        if let Some(task) = &self.mcp.loading {
            let doc = match task.result.try_recv() {
                Ok(v) => v,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err(anyhow::anyhow!("Score loader stopped")),
            };
            let task = self.mcp.loading.take().unwrap();
            let result = doc.and_then(|doc| {
                ensure!(
                    self.mcp.write
                        && self.mcp.revision == task.revision
                        && self.opening.is_none()
                        && !self.shell.editor.dirty(),
                    "Window changed during load"
                );
                self.accept_document(ctx, task.importing, doc);
                Ok(self.status())
            });
            if let Some(tx) = self.mcp.pending.take() {
                let _ = tx.send(result);
            }
            return;
        }
        if self.mcp.pending.is_some() && !self.shell.editor.busy() {
            self.finish_mcp_edit(Some("操作已取消".into()));
        }
        let Some(req) = self.mcp.session.as_ref().and_then(|s| s.rx.try_recv().ok()) else {
            return;
        };
        self.mcp.last = req.name.clone();
        let result = if req.at.elapsed() > Duration::from_secs(10) {
            Err(anyhow::anyhow!("Request expired"))
        } else {
            self.command(ctx, &req.name, &req.args)
        };
        match result {
            Ok(None) => self.mcp.pending = Some(req.reply),
            Ok(Some(v)) => {
                let _ = req.reply.send(Ok(v));
            }
            Err(e) => {
                let _ = req.reply.send(Err(e));
            }
        }
    }
    pub(crate) fn finish_mcp_edit(&mut self, error: Option<String>) {
        if let Some(tx) = self.mcp.pending.take() {
            let _ = tx.send(match error {
                Some(e) => Err(anyhow::anyhow!(e)),
                None => Ok(json!({"revision":self.revision(),"dirty":self.shell.editor.dirty()})),
            });
        }
    }
    fn settings(&self) -> V {
        let app = &self.prefs.app;
        json!({"volume":self.volume,"speed":self.speed,"zoom":self.zoom,"follow":self.follow,"metro":self.metro,"sound":self.sound,"strum":self.strum,
 "metro_volume":app.metro_volume,"show_chords":app.show_chords,"recognize_chords":app.recognize_chords,"chord_diagrams":app.chord_diagrams,"auto_mix":app.auto_mix,"auto_mix_amount":app.auto_mix_amount,"overtone_amount":app.overtone_amount,"steel_string_amount":app.steel_string_amount,"pick_noise_amount":app.pick_noise_amount,"facet_gain_db":app.facet_gain_db})
    }
    fn status(&self) -> V {
        let doc = self.current.as_ref();
        let tracks:Vec<_>=self.mix.iter().enumerate().map(|(i,t)|{
 let model=doc.and_then(|d|d.score_model.tracks.get(i));
 json!({"track":i+1,"name":t.name,"staff":t.display_staff(),"active":self.track==i,"volume":t.volume,"pan":t.pan,"mute":t.mute,"solo":t.solo,"tuning":model.map(|m|&m.tuning),"capo":model.map(|m|m.capo)})
 }).collect();
        json!({"revision":self.revision(),"write":self.mcp.write,"busy":self.mcp.loading.is_some()||self.opening.is_some()||self.shell.editor.busy(),"dirty":self.shell.editor.dirty(),"title":doc.map(|d|&d.info.title),"measures":doc.map(|d|d.info.bars),"tracks":tracks,"settings":self.settings(),"playing":self.playing,"seconds":self.pos,"duration":self.total()})
    }
    fn command(&mut self, ctx: &egui::Context, name: &str, a: &V) -> Result<Option<V>> {
        let read = validate(name, a)?;
        ensure!(
            read || self.mcp.write,
            "只读连接，请在设置 → 智能体 MCP 中允许修改"
        );
        if name == "studio_status" {
            return Ok(Some(self.status()));
        }
        ensure!(
            self.mcp.loading.is_none()
                && self.opening.is_none()
                && !self.shell.editor.busy()
                && self.mcp.pending.is_none(),
            "编辑器正忙，请稍后重试"
        );
        if a.get("revision").is_some() {
            ensure!(a["revision"] == self.revision(), "谱面已变化，请重新读取")
        }
        let action = a["action"].as_str().unwrap_or("");
        match name {
            "set_settings" => {
                ensure!(!a.as_object().unwrap().is_empty(), "No settings supplied");
                macro_rules! patch{($obj:expr,$($key:ident),*)=>{$(if let Some(v)=a.get(stringify!($key)){$obj.$key=serde_json::from_value(v.clone())?;})*}}
                patch!(self, volume, speed, zoom, follow, metro, sound, strum);
                let app = &mut self.prefs.app;
                let old = app.clone();
                patch!(
                    app,
                    metro_volume,
                    show_chords,
                    recognize_chords,
                    chord_diagrams,
                    auto_mix,
                    auto_mix_amount,
                    overtone_amount,
                    steel_string_amount,
                    pick_noise_amount,
                    facet_gain_db
                );
                if *app != old {
                    self.prefs_dirty_at = Some(Instant::now());
                    self.apply_app_settings_to_audio();
                }
                if ["speed", "sound", "strum"]
                    .iter()
                    .any(|k| a.get(*k).is_some())
                {
                    self.reset_scheduling()
                } else {
                    self.audio
                        .set_click_level(self.metro, self.prefs.app.metro_volume);
                    if a.get("volume").is_some() {
                        self.apply_mix()
                    }
                }
            }
            "set_track" if a.get("tuning").is_none() => {
                let t = self
                    .mix
                    .get_mut(index(a, "track"))
                    .context("Unknown track")?;
                ensure!(
                    a.as_object().unwrap().len() > 2,
                    "No track settings supplied"
                );
                if let Some(mode) = a.get("staff") {
                    ensure!(
                        t.default_staff == crate::StaffView::Tab,
                        "该轨不支持切换谱面"
                    );
                    t.staff = serde_json::from_value(mode.clone())?;
                }
                if let Some(v) = a["mute"].as_bool() {
                    t.mute = v
                }
                if let Some(v) = a["solo"].as_bool() {
                    t.solo = v
                }
                if let Some(v) = a["volume"].as_f64() {
                    t.volume = v as f32
                }
                if let Some(v) = a["pan"].as_f64() {
                    t.pan = v as f32
                }
                if a["activate"] == true {
                    self.activate_score_track(index(a, "track"));
                }
                self.reset_scheduling();
            }
            "transport" => {
                ensure!(self.current.is_some(), "No score");
                match action {
                    "play" => self.play(),
                    "pause" => self.pause(),
                    _ => self.seek_to(a["seconds"].as_f64().context("Missing seconds")?),
                }
            }
            "new_score" => {
                ensure!(!self.shell.editor.dirty(), "请先保存未保存的修改");
                self.new_score(ctx);
                if let Some(e) = &self.error {
                    bail!("{e}")
                }
            }
            "save_score" => self.remote_save(a)?,
            "import_score" | "open_score" => {
                ensure!(!self.shell.editor.dirty(), "Save current edits first");
                let (tx, result) = mpsc::channel();
                let importing = name == "import_score";
                let args = a.clone();
                let ctx = ctx.clone();
                self.mcp.loading = Some(Loading {
                    revision: self.mcp.revision,
                    importing,
                    result,
                });
                std::thread::spawn(move || {
                    let _ = tx.send(Self::prepare_document(importing, &args));
                    ctx.request_repaint();
                });
                return Ok(None);
            }
            "read_measures" => return Ok(Some(self.read_measures(a)?)),
            _ => {
                if self.remote_edit(ctx, name, a)? {
                    return Ok(None);
                }
            }
        }
        Ok(Some(self.status()))
    }
    fn read_measures(&self, a: &V) -> Result<V> {
        let d = self.current.as_ref().context("No score")?;
        let ti = index(a, "track");
        let tr = d.score_model.tracks.get(ti).context("Unknown track")?;
        let slot = *gp_render::staff_slots_of_track(&d.layout, ti)
            .first()
            .context("No staff")?;
        let start = index(a, "measure");
        let voice = index(a, "voice");
        let mut bars = vec![];
        for i in start..(start + a["count"].as_u64().unwrap_or(1) as usize).min(d.info.bars) {
            let bar = d.score_model.bar_of(i, slot).context("Unknown measure")?;
            let beats:Vec<_>=bar.voices.get(voice).into_iter().flatten().enumerate().map(|(j,b)|{
 let notes:Vec<_>=b.notes.iter().map(|n|json!({"string":if n.string>=0{tr.tuning.len().checked_sub(n.string as usize)}else{None},"fret":n.fret,"midi":n.midi,"left":n.left_finger,"right":n.right_finger,"muted":n.dead,"palm":n.palm_muted,"ring":n.let_ring,"tap":n.tapped,"vibrato":n.vibrato!=gp_render::model::Vibrato::None,"short":n.accent.is_staccato(),"tie_in":n.tie_destination,"tie_out":n.tie_origin,"bend_percent":n.bend.map(|b|b.dest),"bend":n.bend.map(|b|[b.origin,b.middle,b.dest]),"hopo":n.hopo_origin,"slide":n.slide.map(|s|u8::from(s.shift) | (u8::from(s.legato)<<1) | (u8::from(s.out_downwards)<<2) | (u8::from(s.out_upwards)<<3) | (u8::from(s.into_from_below)<<4) | (u8::from(s.into_from_above)<<5) | (u8::from(s.out_downwards_scrape)<<6) | (u8::from(s.out_upwards_scrape)<<7))})).collect();
 json!({"beat":j+1,"duration":b.duration.to_f64(),"rest":b.rest,"dots":b.dots,"tuplet":b.tuplet,"text":b.text,"lyric":b.lyric,"chord_id":b.chord_id,"notes":notes})
 }).collect();
            let meter = crate::editor::meter(d, i, slot, voice).map(
                |(used, capacity, bad)| json!({"used":used,"capacity":capacity,"mismatch":bad}),
            );
            bars.push(json!({"measure":i+1,"meter":meter,"beats":beats}));
        }
        ensure!(!bars.is_empty(), "Unknown measure");
        Ok(json!({"revision":self.revision(),"track":ti+1,"voice":voice+1,"measures":bars}))
    }
}
pub(crate) fn index(a: &V, k: &str) -> usize {
    a[k].as_u64().unwrap_or(1) as usize - 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn bulk_roundtrip() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        let beat = json!({"denominator":4,"notes":[{"string":1,"fret":3}]});
        let mut bars = vec![json!({"beats":vec![beat.clone();4]}); 359];
        bars[0]["beats"][0]["notes"][0] = json!({"string":1,"fret":3,"tie":true});
        bars[1]["beats"][0]["notes"][0] = json!({"string":1,"fret":3,"bend":[0,100,0],"slide":16});
        let args = json!({"revision":app.revision(),"title":"A & B","tracks":[{"name":"Guitar","tuning":[38,45,50,55,59,64],"measures":bars},{"name":"Bass","program":33,"measures":vec![json!({"beats":[{"denominator":1,"notes":[]}]});359]}]});
        assert!(app.command(&ctx, "import_score", &args).is_err());
        app.mcp.write = true;
        let endpoint = std::env::temp_dir().join(format!("gp-bulk-{}.json", std::process::id()));
        app.mcp.session = Some(Session::start_at(ctx.clone(), endpoint.clone()).unwrap());
        let conn: V = serde_json::from_slice(&fs::read(endpoint).unwrap()).unwrap();
        let send = std::thread::spawn(move || {
            let mut stream =
                TcpStream::connect(("127.0.0.1", conn["port"].as_u64().unwrap() as u16)).unwrap();
            writeln!(
                stream,
                "{}",
                json!({"token":conn["token"],"name":"import_score","args":args})
            )
            .unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            serde_json::from_str::<V>(&line).unwrap()
        });
        let start = Instant::now();
        while !send.is_finished() {
            assert!(start.elapsed().as_secs() < 30);
            app.poll_mcp(&ctx);
            std::thread::sleep(Duration::from_millis(3));
        }
        let reply = send.join().unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        let v = &reply["result"];
        assert_eq!(v["title"], "A & B");
        assert_eq!(v["measures"], 359);
        assert_eq!(v["dirty"], true);
        assert_eq!(v["tracks"][0]["tuning"][0], 38);
        assert_eq!(v["tracks"][1]["tuning"][0], 28);
        let path = std::env::temp_dir().join(format!(
            "gp-bulk-{}-{}.gp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let file = json!({"path":path,"revision":app.revision()});
        assert!(app.command(&ctx, "open_score", &file).is_err());
        app.command(&ctx, "save_score", &file).unwrap();
        assert!(app.command(&ctx, "save_score", &file).is_err());
        run(&ctx, &mut app, "open_score", &file);
        fs::remove_file(path).unwrap();
        let d = app.current.as_ref().unwrap();
        gp_gpif::structure::check_consistency(
            &gp_gpif::GpifDocument::parse(&d.source.xml).unwrap(),
            "import",
        )
        .unwrap();
        let count: usize = (0..359)
            .map(|i| {
                d.score_model.bar_of(i, 0).unwrap().voices[0]
                    .iter()
                    .map(|b| b.notes.len())
                    .sum::<usize>()
            })
            .sum();
        assert_eq!(count, 1436);
        let n = &d.score_model.bar_of(1, 0).unwrap().voices[0][0].notes[0];
        assert!(n.slide.unwrap().into_from_below);
        assert_eq!(n.bend.unwrap().middle, 100.);
        let v = app.read_measures(&json!({"track":1,"measure":1})).unwrap();
        assert_eq!(v["measures"][0]["beats"][0]["notes"][0]["tie_out"], true);
    }

    #[test]
    fn bulk_undo_and_rollback() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.mcp.write = true;
        app.command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .unwrap();
        let rev = app.revision();
        let mut args = json!({"revision":rev,"operations":[{"track":1,"action":"insert_bar","measure":4},{"action":"put","track":1,"measure":5,"beat":1,"string":7,"fret":5}]});
        app.command(&ctx, "batch_edit", &args).unwrap();
        while app.shell.editor.busy() {
            app.poll_edit(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(app.revision(), rev);
        assert_eq!(app.status()["measures"], 4);
        args["operations"][1]["string"] = json!(1);
        run(&ctx, &mut app, "batch_edit", &args);
        assert!(app.command(&ctx, "batch_edit", &args).is_err());
        let bar = json!({"beats":[{"denominator":1,"notes":[{"string":2,"fret":4},{"string":3,"fret":2}]}]});
        let replacement =
            json!({"revision":app.revision(),"track":1,"measure":4,"measures":[bar,bar]});
        run(&ctx, &mut app, "replace_measures", &replacement);
        let read = || app.read_measures(&json!({"track":1,"measure":5})).unwrap();
        assert_eq!(
            read()["measures"][0]["beats"][0]["notes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        for expected in [5, 4] {
            let undo = json!({"revision":app.revision(),"action":"undo"});
            run(&ctx, &mut app, "history", &undo);
            assert_eq!(app.status()["measures"], expected);
        }
    }
    use super::*;
    #[test]
    fn permissions_revision_and_settings() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        let settings = json!({"speed":0.7,"metro":true,"recognize_chords":true});
        assert!(app.command(&ctx, "set_settings", &settings).is_err());
        app.mcp.write = true;
        let old = app.speed;
        assert!(app
            .command(&ctx, "set_settings", &json!({"speed":1.2,"volume":2}))
            .is_err());
        assert_eq!(old, app.speed);
        app.command(&ctx, "set_settings", &settings).unwrap();
        assert!(app.metro && app.prefs.app.recognize_chords);
        assert_eq!(app.speed, 0.7);
        assert!(app
            .command(&ctx, "new_score", &json!({"revision":"stale"}))
            .is_err());
        assert!(app
            .command(&ctx, "read_measures", &json!({"track":0,"measure":1}))
            .is_err());
    }
    fn run(ctx: &egui::Context, app: &mut GpStudio, name: &str, args: &V) {
        assert!(app.command(ctx, name, args).unwrap().is_none());
        let (tx, rx) = mpsc::channel();
        app.mcp.pending = Some(tx);
        let start = Instant::now();
        while app.shell.editor.busy() || app.mcp.loading.is_some() {
            if app.mcp.loading.is_some() {
                app.poll_mcp(ctx);
            }
            assert!(start.elapsed().as_secs() < 10);
            app.poll_edit(ctx);
            std::thread::sleep(Duration::from_millis(2))
        }
        assert_eq!(rx.try_recv().unwrap().unwrap()["revision"], app.revision());
    }
    #[test]
    fn insert_remove_and_restore_measures() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.mcp.write = true;
        app.command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .unwrap();
        assert_eq!(app.status()["measures"], 4);
        for (action, measure, count) in [
            ("insert_bar", 4, 5),
            ("insert_bar", 1, 6),
            ("remove_bar", 2, 5),
            ("undo", 0, 6),
            ("redo", 0, 5),
            ("remove_bar", 5, 4),
        ] {
            let mut args = json!({"revision":app.revision(),"action":action});
            let tool = if measure == 0 {
                "history"
            } else {
                args["track"] = json!(1);
                args["measure"] = json!(measure);
                "edit_tab"
            };
            run(&ctx, &mut app, tool, &args);
            assert_eq!(app.status()["measures"], count);
            let data = app
                .read_measures(&json!({"track":1,"measure":1,"count":8}))
                .unwrap();
            assert_eq!(data["measures"].as_array().unwrap().len(), count);
        }
    }
    #[test]
    fn edits_are_undoable_and_stale_writes_fail() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.mcp.write = true;
        app.command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .unwrap();
        let read = json!({"track":1,"measure":1});
        let put = json!({"revision":app.revision(),"action":"put","measure":1,"beat":1,"string":1,"track":1,"fret":5,"left":"I"});
        run(&ctx, &mut app, "edit_tab", &put);
        let result = app.read_measures(&read).unwrap();
        let note = &result["measures"][0]["beats"][0]["notes"][0];
        assert_eq!(note["string"], 1);
        assert_eq!(note["fret"], 5);
        assert_eq!(note["left"], "I");
        assert!(app.command(&ctx, "edit_tab", &put).is_err());
        assert!(app
            .command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .is_err());
        let undo = json!({"action":"undo","revision":app.revision()});
        run(&ctx, &mut app, "history", &undo);
        assert_eq!(
            app.read_measures(&read).unwrap()["measures"][0]["beats"][0]["notes"],
            json!([])
        );
    }
    #[test]
    fn retune_and_tie_across_bars_roundtrip() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.mcp.write = true;
        app.command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .unwrap();
        let edit = |app: &mut GpStudio, name: &str, mut args: V| {
            args["revision"] = json!(app.revision());
            run(&ctx, app, name, &args);
        };
        let tuning = json!([38, 45, 50, 55, 59, 64]);
        let read = |app: &GpStudio| {
            app.read_measures(&json!({"track":1,"measure":2})).unwrap()["measures"][0]["beats"][0]
                ["notes"][0]
                .clone()
        };
        for (m, b) in [(1, 4), (2, 1), (2, 2)] {
            edit(
                &mut app,
                "edit_tab",
                json!({"action":"put","track":1,"measure":m,"beat":b,"string":6,"fret":2}),
            );
        }
        for (m, b) in [(1, 4), (2, 1)] {
            edit(
                &mut app,
                "edit_tab",
                json!({"action":"tie","track":1,"measure":m,"beat":b,"string":6}),
            );
        }
        assert_eq!(read(&app)["tie_in"], true);
        assert_eq!(read(&app)["tie_out"], true);
        edit(&mut app, "set_track", json!({"track":1,"tuning":tuning}));
        assert_eq!(app.status()["tracks"][0]["tuning"], tuning);
        assert_eq!(read(&app)["midi"], 40);
        assert_eq!(read(&app)["fret"], 2);
        let doc = app.current.as_ref().unwrap();
        let saved = doc.source.export().unwrap();
        let reopened =
            crate::score::from_bytes(&doc.info.path, std::sync::Arc::from(saved.as_ref())).unwrap();
        assert_eq!(
            reopened.score_model.tracks[0].tuning,
            vec![38, 45, 50, 55, 59, 64]
        );
        let n = &reopened.score_model.bar_of(1, 0).unwrap().voices[0][0].notes[0];
        assert!(n.tie_origin && n.tie_destination);
        assert_eq!(reopened.tracks_audio[0].notes.len(), 1);
        assert_eq!(reopened.tracks_audio[0].notes[0].pitches[0].midi, 40);
        edit(&mut app, "history", json!({"action":"undo"}));
        assert_eq!(read(&app)["midi"], 42);
        edit(&mut app, "history", json!({"action":"redo"}));
        assert_eq!(read(&app)["midi"], 40);
        edit(
            &mut app,
            "edit_tab",
            json!({"action":"untie","track":1,"measure":1,"beat":4,"string":6}),
        );
        assert_eq!(read(&app)["tie_in"], false);
        assert_eq!(read(&app)["tie_out"], true);
        assert_eq!(app.current.as_ref().unwrap().tracks_audio[0].notes.len(), 2);
    }
    #[test]
    fn invalid_retunes_and_ties_leave_no_partial_changes() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.mcp.write = true;
        app.command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .unwrap();
        for b in 1..=2 {
            let put = json!({"action":"put","track":1,"measure":1,"beat":b,"string":1,"fret":b,"revision":app.revision()});
            run(&ctx, &mut app, "edit_tab", &put);
        }
        let rev = app.revision();
        for arr in [
            json!([38]),
            json!([38, 45, 50, 55, 59, 128]),
            json!([38, 45, 50, 55, 59, 1.5]),
        ] {
            assert!(app
                .command(
                    &ctx,
                    "set_track",
                    &json!({"track":1,"revision":rev,"tuning":arr})
                )
                .is_err());
        }
        assert!(app
            .command(
                &ctx,
                "set_track",
                &json!({"track":1,"revision":rev,"tuning":[38,45,50,55,59,64],"mute":true})
            )
            .is_err());
        for b in [1, 2, 3] {
            assert!(app.command(&ctx,"edit_tab",&json!({"action":"tie","track":1,"measure":1,"beat":b,"string":1,"revision":rev})).is_err());
        }
        assert!(!app.shell.editor.busy());
        assert_eq!(rev, app.revision());
    }

    #[test]
    fn same_pitch_ties_keep_strings_independent() {
        let mut app = crate::bend_tests::scheduling_fixture();
        let ctx = egui::Context::default();
        app.mcp.write = true;
        app.command(&ctx, "new_score", &json!({"revision":app.revision()}))
            .unwrap();
        for (string, fret) in [(1, 0), (2, 5)] {
            for beat in [1, 2] {
                let put = json!({"action":"put","track":1,"measure":1,"beat":beat,"string":string,"fret":fret,"revision":app.revision()});
                run(&ctx, &mut app, "edit_tab", &put);
            }
            let tie = json!({"action":"tie","track":1,"measure":1,"beat":1,"string":string,"revision":app.revision()});
            run(&ctx, &mut app, "edit_tab", &tie);
        }
        let events = &app.current.as_ref().unwrap().tracks_audio[0].notes;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].pitches.len(), 2);
        assert!(events[0].pitches.iter().all(|p| p.midi == 64));
    }
}
