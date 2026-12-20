use super::*;
use crate::pedalhost::{PackDef, PedalUiState};

impl GpStudio {
    pub(super) fn fx_editor_window(&mut self, ctx: &egui::Context) {
        let Some(lane) = self.fx_track else { return };
        let title = format!("效果器 · {}", self.mix.get(lane).map(|t| t.name.as_str()).unwrap_or_default());
        let builder = egui::ViewportBuilder::default().with_title(title)
            .with_inner_size([1100., 650.]).with_min_inner_size([580., 380.])
            .with_resizable(true).with_maximize_button(true);
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("fx-native"), builder, |ui,_| {
            #[cfg(windows)]
            if ui.ctx().cumulative_frame_nr() == 0 {
                crate::ui_theme::dark_title_bars();
            }
            if ui.input(|i| i.viewport().close_requested()) {
                self.fx_track=None;
                return;
            }
            Frame::NONE.fill(SURFACE_1).inner_margin(12).show(ui,|ui| self.fx_board(ui,lane));
        });
    }
    fn cabinet_controls(&mut self, ui: &mut egui::Ui, lane: usize) {
        let Some(old) = self.audio.cabinet_settings(lane) else { return };
        let mut cab = old.clone();
        let names = ["2×12 清晰", "1×12 开放", "4×12 厚重"];
        let label = cab.path.as_ref().and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| names[cab.preset.min(2)].to_owned());
        toggle_chip(ui, "箱体", &mut cab.enabled, true);
        ui.menu_button("箱体调节", |ui| {
            ui.set_min_width(290.);
            ui.label(RichText::new(label).strong());
            ui.horizontal(|ui| {
                for (i, name) in names.iter().enumerate() {
                    if ui.selectable_label(cab.path.is_none() && cab.preset == i, *name).clicked() {
                        cab.path = None;
                        cab.preset = i;
                        cab.enabled = true;
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button("加载 IR WAV…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().add_filter("IR", &["wav"]).pick_file() {
                        cab.path = Some(path);
                        cab.enabled = true;
                    }
                }
                if ui.button("恢复默认").clicked() { cab = Default::default(); }
            });
            ui.separator();
            ui.add(egui::Slider::new(&mut cab.low, 20.0..=500.0).logarithmic(true).suffix(" Hz").text("低切"));
            ui.add(egui::Slider::new(&mut cab.high, 1500.0..=20000.0).logarithmic(true).suffix(" Hz").text("高切"));
            ui.add(egui::Slider::new(&mut cab.mix, 0.0..=100.0).suffix("%").text("湿声"));
            ui.add(egui::Slider::new(&mut cab.db, -24.0..=12.0).suffix(" dB").text("输出"));
            ui.checkbox(&mut cab.invert, "反转湿声相位");
            ui.separator();
            ui.label(RichText::new("七段图示 EQ（效果器后）").strong());
            for (i, hz) in [80, 160, 315, 630, 1250, 2500, 5000].iter().enumerate() {
                ui.add(egui::Slider::new(&mut cab.eq[i], -12.0..=12.0)
                    .suffix(" dB").text(format!("{} Hz", hz)));
            }
        });
        if cab != old {
            match self.audio.set_cabinet(lane, cab) {
                Ok(()) => {
                    self.fx_error = None;
                    self.capture_pedal_settings(lane);
                    self.prefs_dirty_at = Some(std::time::Instant::now());
                }
                Err(e) => self.fx_error = Some(e),
            }
        }
    }

    fn fx_board(&mut self, ui: &mut egui::Ui, lane: usize) {
        let packs = self.audio.pedal_packs();
        let mut units = self.audio.pedal_snapshot(lane);
        let mut changed = false;
        let size = ui.available_size();
        let library = (size.x * 0.26).clamp(193.0, 330.0);
        let id = ui.scope_id().with("zoom");
        let mut zoom = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(1.);
        let mut reveal = false;
        let mut selected = self.fx_selected_slot.unwrap_or(0).min(units.len().saturating_sub(1));
        ui.horizontal_wrapped(|ui|{
                    ui.heading(format!("效果链  {}",units.len()));
                    if !units.is_empty() {
                        ui.menu_button("清空",|ui|{
                            if ui.button("确认清空本轨效果链").clicked() {
                                for i in (0..units.len()).rev(){ self.audio.pedal_remove(lane,i); }
                                units.clear(); selected=0; changed=true; ui.close();
                            }
                        });
                    }
                    for (up,text,ok) in [(true,"前移",selected>0),(false,"后移",selected+1<units.len())]{
                        if ui.add_enabled(ok,egui::Button::new(text)).clicked(){
                            let next=if up{selected-1}else{selected+1};
                            if !self.audio.pedal_move(lane,selected,next){continue;}
                            units.swap(selected,next);
                            selected=next; changed=true; reveal=true;
                        }
                    }
                    if ui.add_enabled(!units.is_empty(),egui::Button::new("移除")).clicked(){
                        self.audio.pedal_remove(lane,selected);
                        units.remove(selected);
                        selected=selected.min(units.len().saturating_sub(1)); changed=true;
                    }
            ui.separator();
            ui.label("缩放");
            ui.add(egui::Slider::new(&mut zoom,0.55..=1.7).show_value(false));
            if ui.button(format!("{:.0}%",zoom*100.)).on_hover_text("重置缩放").clicked(){zoom=1.;}
            ui.separator();
            self.cabinet_controls(ui, lane);
            ui.separator();
            if ui.button("保存预设").clicked() {
                if let Some(mut path) = rfd::FileDialog::new().add_filter("GP Studio 音色", &["gpfx"])
                    .set_file_name("我的音色.gpfx").save_file() {
                    if path.extension().is_none() { path.set_extension("gpfx"); }
                    self.fx_error = self.export_preset(lane, &path).err().map(|e| format!("{e:#}"));
                }
            }
            if ui.button("打开预设").clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("GP Studio 音色", &["gpfx"]).pick_file() {
                    self.open_preset(&path, lane);
                    if let Some(err) = self.error.take() { self.fx_error = Some(err); }
                }
            }
        });
        ui.data_mut(|d|d.insert_temp(id,zoom));
        ui.separator();
        let size=ui.available_size();
        ui.with_layout(Layout::right_to_left(Align::TOP),|ui|{
            ui.allocate_ui_with_layout(Vec2::new(library,size.y), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(library);
                ui.heading("效果器库");
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    let w = ui.available_width() - 36.0;
                    ui.add(egui::TextEdit::singleline(&mut self.fx_search).desired_width(w).hint_text("搜索名称或类型"));
                    if ui.small_button("×").on_hover_text("清除搜索").clicked() { self.fx_search.clear(); }
                });
                let q = self.fx_search.trim().to_lowercase();
                let mut list: Vec<_> = packs.iter().filter(|p| p.dll.is_some() &&
                    format!("{} {} {}",p.display_name,p.stem,p.effect_types.join(" ")).to_lowercase().contains(&q)).collect();
                list.sort_by_key(|p| p.effect_types.first());
                if list.is_empty() {
                    ui.label(if packs.is_empty() { "未找到效果器，请检查 GP_STUDIO_PEDAL_DIR" } else { "无匹配的效果器" });
                }
                if let Some(err) = &self.fx_error { ui.colored_label(AMBER,err); }
                egui::ScrollArea::vertical().id_salt(("library",&q)).auto_shrink([false,false]).show(ui, |ui| {
                    let mut last = "";
                    for def in list {
                        let group = def.effect_types.first().map(String::as_str).unwrap_or("其他");
                        if group != last {
                            ui.add_space(7.0);
                            ui.label(RichText::new(group).size(12.0).color(MUTED));
                            last = group;
                        }
                        let existing = units.iter().position(|u| u.name == def.stem);
                        ui.horizontal(|ui| {
                            let (rect,_) = ui.allocate_exact_size(Vec2::new(30.0,40.0),Sense::hover());
                            if let Some(t) = def.thumbnail.as_ref().and_then(|p| self.fx_texture(ui.ctx(),&def.stem,p)) {
                                let s = t.resolution_vec2();
                                let scale = (30.0/s.x).min(40.0/s.y);
                                ui.painter().image(t.id(),Rect::from_center_size(rect.center(),s*scale),Rect::from_min_max(Pos2::ZERO,Pos2::new(1.0,1.0)),Color32::WHITE);
                            }
                            let w = ui.available_width()-4.0;
                            let label = if existing.is_some() { "定位" } else { "＋" };
                            let name = ui.add_sized([w-50.0,34.0],egui::Label::new(&def.display_name).truncate().sense(Sense::click())).on_hover_text(&def.display_name);
                            let add = ui.add_sized([38.0,27.0],egui::Button::new(label));
                            if add.clicked() || name.clicked() {
                                self.fx_error = None;
                                if let Some(i) = existing { selected=i; reveal=true; }
                                else {
                                    match self.audio.pedal_add(lane,&def.stem) {
                                        Ok(i) => { selected=i; reveal=true; changed=true; units=self.audio.pedal_snapshot(lane); }
                                        Err(e) => self.fx_error=Some(e),
                                    }
                                }
                            }
                        });
                    }
                });
            });
            ui.separator();
            ui.vertical(|ui|{
                let h=(ui.available_height()-124.).max(140.);
                let w=ui.available_width();
                let board=Vec2::new(w,h);
                ui.allocate_ui_with_layout(board,Layout::top_down(Align::LEFT),|ui|{
                    ui.painter().rect_filled(Rect::from_min_size(ui.cursor().min,board),6.,SURFACE_0);
                    if units.is_empty(){
                        ui.centered_and_justified(|ui|ui.label("直通 · 未添加效果器"));
                        return;
                    }
                    egui::ScrollArea::both().id_salt(("board",lane)).auto_shrink([false,false]).show(ui,|ui|{
                        let height=((h-72.).min(380.)*zoom).max(120.);
                        let top=((h-height-48.)*0.5).max(12.);
                        ui.add_space(top);
                        let viewport = ui.clip_rect();
                        let mut slots = Vec::with_capacity(units.len());
                        let mut drag = None;
                        ui.horizontal_top(|ui|{
                            ui.add_space(18.);
                            for (idx,u) in units.iter().enumerate(){
                                let def=packs.iter().find(|d|d.stem==u.name);
                                let aspect=def.and_then(|d|{
                                    let mm=&d.visual["dimensions_mm"];
                                    Some((mm[0].as_f64()? / mm[1].as_f64()?) as f32)
                                }).filter(|x|x.is_finite() && *x>0.).unwrap_or(0.58);
                                let dim=Vec2::new(height*aspect,height);
                                let width=dim.x.max(130.);
                                let (area,_)=ui.allocate_exact_size(Vec2::new(width,height+38.),Sense::hover());
                                let cell=Rect::from_center_size(area.center()-Vec2::new(0.,19.),dim);
                                slots.push(area);
                                let shell = ui.interact(area,ui.scope_id().with(("slot",lane,idx)),Sense::click_and_drag())
                                    .on_hover_cursor(egui::CursorIcon::Grab);
                                if shell.clicked() || shell.drag_started(){
                                    selected=idx;
                                }
                                if shell.dragged() || shell.drag_stopped() {
                                    drag = Some((idx, shell.drag_stopped()));
                                }
                                if let Some(d)=def{
                                    if self.fx_pedal(ui,cell,lane,idx,u,d){selected=idx;changed=true;}
                                }
                                let label=def.map(|d|d.display_name.as_str()).unwrap_or(&u.name);
                                let plate=Rect::from_min_size(Pos2::new(area.left(),cell.bottom()+10.),Vec2::new(width,26.));
                                let painter=ui.painter();
                                if idx==selected{
                                    painter.rect_stroke(cell.expand(5.),9.,Stroke::new(2.,ACCENT),egui::StrokeKind::Outside);
                                    painter.rect_filled(plate,5.,Color32::from_rgb(26,72,122));
                                    if reveal{ui.scroll_to_rect(area,Some(Align::Center));}
                                }
                                painter.with_clip_rect(plate.intersect(ui.clip_rect())).text(plate.center(),Align2::CENTER_CENTER,label,FontId::proportional(13.),if u.enabled{TEXT}else{MUTED});
                                ui.add_space(20.);
                            }
                        });
                        if let Some((from, stopped)) = drag {
                            let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {return};
                            if !viewport.contains(pos) {return;}
                            let (to, x) = insertion(&slots, from, pos.x);
                            if stopped {
                                if from != to && self.audio.pedal_move(lane,from,to) {
                                    let moved = units.remove(from);
                                    units.insert(to,moved);
                                    selected = to;
                                    changed = true;
                                }
                                return;
                            }
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                            let painter = ui.painter();
                            let src = slots[from];
                            painter.rect_filled(src, 6., Color32::from_black_alpha(110));
                            painter.line_segment([Pos2::new(x,src.top()),Pos2::new(x,src.bottom())],Stroke::new(4.,ACCENT));
                            let name = &units[from].name;
                            let label = packs.iter().find(|d| &d.stem==name).map(|d| &d.display_name).unwrap_or(name);
                            let tag = Rect::from_center_size(pos-Vec2::new(0.,22.),Vec2::new(180.,28.));
                            painter.rect_filled(tag,6.,Color32::from_rgb(26,72,122));
                            painter.text(tag.center(),Align2::CENTER_CENTER,label,FontId::proportional(13.),TEXT);
                            let edge = (viewport.left()+36.-pos.x).max(0.)-(pos.x-viewport.right()+36.).max(0.);
                            if edge != 0. {
                                ui.scroll_with_delta(Vec2::new(edge*0.45,0.));
                                ui.ctx().request_repaint();
                            }
                        }
                    });
                });
                ui.separator();
                let Some(unit)=units.get(selected) else{return};
                let def=packs.iter().find(|d| d.stem==unit.name);
                ui.horizontal_wrapped(|ui|{
                    ui.strong(def.map(|d| &d.display_name).unwrap_or(&unit.name));
                    ui.label(RichText::new(if unit.enabled{"已启用"}else{"已旁通"}).color(if unit.enabled{ACCENT_HOVER}else{MUTED}));
                    if ui.button(if unit.enabled{"旁通"}else{"启用"}).clicked(){
                        self.audio.pedal_set_enabled(lane,selected,!unit.enabled); changed=true;
                    }
                    if ui.button("恢复默认参数").clicked(){
                        for (ci,role) in unit.roles.iter().enumerate(){
                            if let Some(c)=def.and_then(|d| d.controls.iter().find(|c| &c.id==role)){
                                self.audio.pedal_set_control(lane,selected,ci,c.default_norm); changed=true;
                            }
                        }
                    }
                });
                egui::ScrollArea::both().id_salt(("params",lane,selected)).show(ui,|ui|{
                    ui.horizontal_top(|ui|{
                            for (ci,role) in unit.roles.iter().enumerate(){
                                let Some(&value)=unit.controls.get(ci) else{continue};
                                let c=def.and_then(|d|d.controls.iter().find(|c|&c.id==role));
                            ui.vertical(|ui|{
                                ui.set_width(205.);
                                let mut next=value;
                                ui.horizontal(|ui|{
                                    ui.label(RichText::new(c.map(|p|&p.name).unwrap_or(role)).strong());
                                    if let Some(p)=c {
                                        if ui.small_button("复位").clicked(){next=p.default_norm;}
                                    }
                                });
                                if let Some(p)=c.filter(|p|p.choices.len()>1){
                                    let n=(p.choices.len()-1) as f32;
                                    ui.horizontal_wrapped(|ui|{
                                        for (j,choice) in p.choices.iter().enumerate(){
                                            if ui.selectable_label((next*n).round() as usize==j,choice).clicked(){next=j as f32/n;}
                                        }
                                    });
                                }else{
                                    ui.spacing_mut().slider_width=(ui.available_width()-74.0).max(72.0);
                                    let mut pct=next*100.0;
                                    if ui.add(egui::Slider::new(&mut pct,0.0..=100.0).suffix(" %").fixed_decimals(1)).changed(){next=pct/100.0;}
                                }
                                if next!=value{self.audio.pedal_set_control(lane,selected,ci,next);changed=true;}
                                ui.add_space(10.0);
                            });
                        }
                    });
                });
            });
        });
        self.fx_selected_slot=(!units.is_empty()).then_some(selected);
        if changed { self.capture_pedal_settings(lane); self.prefs_dirty_at=Some(std::time::Instant::now()); }
    }
    /// Load (once) and cache a pack's panel artwork texture.
    fn fx_texture(&mut self, ctx: &egui::Context, stem: &str, path: &std::path::Path) -> Option<egui::TextureHandle> {
        if let Some(t) = self.fx_textures.get(stem) {
            return Some(t.clone());
        }
        let img = image::open(path).ok()?;
        let img = img.to_rgba8();
        let (w, h) = img.dimensions();
        let color = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
        let tex = ctx.load_texture(format!("fx-{stem}"), color, egui::TextureOptions::LINEAR);
        self.fx_textures.insert(stem.to_string(), tex.clone());
        Some(tex)
    }
    fn fx_pedal(&mut self, ui:&mut egui::Ui, rect:Rect, lane:usize, idx:usize, unit:&PedalUiState, d:&PackDef)->bool {
        let p=ui.painter().clone();
        let render=&d.visual["render"];
        let color=|key:&str,default:Color32|render[key].as_str().and_then(|s|Color32::from_hex(s).ok()).unwrap_or(default);
        let w=rect.width();
        let point=|x,y|rect.min+Vec2::new(w*x,rect.height()*y);
        let pos=|key:&str|Some(point(d.visual[key][0].as_f64()? as f32,d.visual[key][1].as_f64()? as f32));
        let body=color("body_top",SURFACE_3);
        p.rect_filled(rect.translate(Vec2::new(1.,5.)),8.,Color32::BLACK);
        p.rect_filled(rect,8.,body);
        let key=format!("panel-{}",d.stem);
        if !self.fx_textures.contains_key(&key){
            if let Some(img)=panel_image(d){
                self.fx_textures.insert(key.clone(),ui.ctx().load_texture(&key,img,egui::TextureOptions::LINEAR));
            }
        }
        if let Some(tex)=self.fx_textures.get(&key){
            p.image(tex.id(),rect,Rect::from_min_max(Pos2::ZERO,Pos2::new(1.,1.)),Color32::WHITE);
        }
        p.rect_stroke(rect,8.,Stroke::new(2.,Color32::from_white_alpha(60)),egui::StrokeKind::Inside);
        let mut changed=false;
        for hp in &d.hardware{
            let Some(ci)=unit.roles.iter().position(|x|x==&hp.id) else{continue};
            let Some(&value)=unit.controls.get(ci) else{continue};
            let c=d.controls.iter().find(|c|c.id==hp.id);
            let center=point(hp.x,hp.y);
            let r=(hp.size*w*0.5).clamp(4.,w*0.4);
            let resp=ui.interact(Rect::from_center_size(center,Vec2::splat(2.*r)),ui.scope_id().with((lane,idx,ci)),Sense::click_and_drag());
            let mut v=value;
            let steps=c.map_or(0,|c|c.choices.len());
            if steps>1 || hp.style.starts_with("toggle") || hp.style=="button"{
                let n=steps.max(2);
                if resp.clicked(){v=(((v*(n-1) as f32).round() as usize+1)%n) as f32/(n-1) as f32;}
                metal(&p,center,r);
                p.circle_filled(center,r*0.63,Color32::BLACK);
                metal(&p,center+Vec2::new(0.,(0.5-v)*r),r*0.46);
            }else{
                if resp.double_clicked(){v=c.map_or(0.5,|c|c.default_norm);}
                else if resp.dragged(){
                    let speed=if ui.input(|i|i.modifiers.shift){700.}else{140.};
                    v=(v-resp.drag_delta().y/speed).clamp(0.,1.);
                }
                let angle=(v-0.5)*4.71;
                let dir=|a:f32|Vec2::new(a.sin(),-a.cos());
                p.circle_filled(center+Vec2::new(1.,r*0.16),r*1.04,Color32::from_black_alpha(100));
                p.circle_filled(center,r,color("knob_skirt",Color32::from_gray(24)));
                for k in 0..36{
                    let a=angle+k as f32*std::f32::consts::TAU/36.;
                    let t=dir(a)*r;
                    p.line_segment([center+t*0.82,center+t],Stroke::new(1.,Color32::from_white_alpha((42.+a.cos()*32.) as u8)));
                }
                let cap=color("knob_cap",Color32::from_gray(39));
                p.circle_filled(center,r*0.86,cap);
                p.circle_stroke(center,r*0.85,Stroke::new(1.,Color32::from_white_alpha(64)));
                p.circle_filled(center-Vec2::splat(r*0.06),r*0.77,Color32::from_white_alpha(10));
                let t=dir(angle)*r;
                p.line_segment([center+t*0.38,center+t*0.94],Stroke::new((r*0.11).max(1.),color("pointer",Color32::WHITE)));
            }
            if v!=value{self.audio.pedal_set_control(lane,idx,ci,v);changed=true;}
            resp.on_hover_text(format!("{}  {:.1}%",c.map_or(&hp.id,|c|&c.name),v*100.));
        }
        if let Some(led)=pos("led"){
            p.circle_filled(led,w*0.018,if unit.enabled{color("led_color",ACCENT)}else{Color32::BLACK});
        }
        if let Some(center)=pos("stomp"){
            let r=w*render["footswitch_size"].as_f64().unwrap_or(0.2) as f32*0.5;
            metal(&p,center,r);
            metal(&p,center,r*0.65);
            if ui.interact(Rect::from_center_size(center,Vec2::splat(r*2.)),ui.scope_id().with(("stomp",idx)),Sense::click()).clicked(){
                self.audio.pedal_set_enabled(lane,idx,!unit.enabled);changed=true;
            }
        }
        if !unit.enabled{p.rect_filled(rect,8.,Color32::from_black_alpha(96));}
        changed
    }
}

fn insertion(slots: &[Rect], from: usize, x: f32) -> (usize, f32) {
    let gap = slots.partition_point(|r| r.center().x < x);
    let line = if gap == 0 {slots[0].left()-10.}
        else if gap == slots.len() {slots[gap-1].right()+10.}
        else {(slots[gap-1].right()+slots[gap].left())*0.5};
    (gap - usize::from(gap > from), line)
}

#[test]
fn reorder_across_different_widths() {
    let slots = [(0.,100.),(120.,400.),(420.,540.),(560.,680.)]
        .map(|(a,b)| Rect::from_min_max(Pos2::new(a,0.),Pos2::new(b,100.)));
    assert_eq!(insertion(&slots,0,690.).0,3);
    assert_eq!(insertion(&slots,3,0.).0,0);
    assert_eq!(insertion(&slots,0,500.),(2,550.));
    assert_eq!(insertion(&slots,1,370.).0,1);
}

fn metal(p:&egui::Painter,c:Pos2,r:f32){
    p.circle_filled(c,r,Color32::from_gray(67));
    p.circle_filled(c-Vec2::splat(r*0.06),r*0.92,Color32::from_gray(226));
    p.circle_filled(c,r*0.83,Color32::from_gray(161));
}
#[cfg(test)]
#[test]
fn installed_pedal_artwork_renders(){
    let Some(root)=crate::pedalhost::default_chain_dir() else{return};
    let mut n=0;
    for d in crate::pedalhost::scan_packs(&root){
        if d.dll.is_none() || !d.artwork.exists(){continue;}
        let img=panel_image(&d).expect(&d.stem);
        assert!(img.pixels().iter().any(|p|p.a()>0),"{}",d.stem);
        n+=1;
    }
    eprintln!("Rendered {n} panels");
}

fn panel_image(d:&PackDef)->Option<egui::ColorImage>{
    use resvg::{tiny_skia,usvg};
    let svg=std::fs::read_to_string(&d.artwork).ok()?;
    let tree=usvg::Tree::from_str(&svg,&usvg::Options::default(),&usvg::Resolvers::default()).ok()?;
    let size=tree.size();
    let scale=1024./size.width().max(size.height());
    let w=(size.width()*scale).round() as u32;
    let h=(size.height()*scale).round() as u32;
    let mut pix=tiny_skia::Pixmap::new(w,h)?;
    resvg::render(&tree,tiny_skia::Transform::from_scale(scale,scale),&mut pix.as_mut());
    Some(egui::ColorImage::from_rgba_premultiplied([w as usize,h as usize],pix.data()))
}
