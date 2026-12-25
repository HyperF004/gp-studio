use super::*;
use crate::cabinet::Settings;

fn parameter(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    unit: &str,
    default: f32,
) {
    ui.horizontal(|ui| {
        ui.add_sized([40., 24.], egui::Label::new(label));
        ui.spacing_mut().slider_width = (ui.available_width() - 100.).max(90.);
        let hz = unit == " Hz";
        let step = if hz && default > 1000. {
            10.
        } else if unit == " dB" {
            0.1
        } else {
            1.
        };
        let drag = ui.add(
            egui::Slider::new(value, range.clone())
                .logarithmic(hz)
                .step_by(step)
                .show_value(false)
                .trailing_fill(true),
        );
        if drag.double_clicked() {
            *value = default;
        }
        drag.on_hover_text("双击恢复默认值");
        ui.add(
            egui::DragValue::new(value)
                .speed(step)
                .range(range)
                .suffix(unit)
                .fixed_decimals(usize::from(unit == " dB"))
                .min_size(Vec2::new(84., 24.)),
        )
        .on_hover_text("点击输入数值，左右拖动微调");
    });
}

pub(super) fn controls(ui: &mut egui::Ui, cab: &mut Settings) {
    ui.spacing_mut().item_spacing = Vec2::new(6., 8.);
    ui.spacing_mut().button_padding = Vec2::new(7., 5.);
    ui.horizontal(|ui| {
        ui.label(bold("箱体模拟", 15., TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .small_button("重置箱体")
                .on_hover_text("恢复内置箱体及默认参数，保留七段 EQ")
                .clicked()
            {
                *cab = Settings {
                    eq: cab.eq,
                    ..Default::default()
                };
            }
        });
    });
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 12.) / 3.;
        for (i, name) in ["2×12 清晰", "1×12 开放", "4×12 厚重"].iter().enumerate() {
            let selected = cab.path.is_none() && cab.preset == i;
            let text = bold(*name, 12., if selected { ACCENT_DARK } else { TEXT_SOFT });
            if ui
                .add_sized(
                    [width, 34.],
                    egui::Button::new(text).fill(if selected { ACCENT } else { SURFACE_2 }),
                )
                .clicked()
            {
                cab.path = None;
                cab.preset = i;
                cab.enabled = true;
            }
        }
    });
    ui.horizontal(|ui| {
        if ui.button("加载 IR WAV…").clicked() {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("IR", &["wav"])
                .pick_file()
            {
                cab.path = Some(path);
                cab.enabled = true;
            }
        }
        if let Some(path) = &cab.path {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            ui.add(egui::Label::new(RichText::new(name).color(ACCENT)).truncate())
                .on_hover_text(path.display().to_string());
        } else {
            tool_label(ui, "使用内置箱体");
        }
    });
    ui.separator();
    let defaults = Settings::default();
    parameter(ui, "低切", &mut cab.low, 20.0..=500.0, " Hz", defaults.low);
    parameter(
        ui,
        "高切",
        &mut cab.high,
        1500.0..=20000.0,
        " Hz",
        defaults.high,
    );
    parameter(ui, "湿声", &mut cab.mix, 0.0..=100.0, " %", defaults.mix);
    parameter(ui, "输出", &mut cab.db, -24.0..=12.0, " dB", defaults.db);
    ui.checkbox(&mut cab.invert, "反转湿声相位");
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(bold("七段均衡", 14., TEXT));
        tool_label(ui, "±12 dB");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("EQ 归零").clicked() {
                cab.eq.fill(0.);
            }
        });
    });
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 2.;
        let width = (ui.available_width() - 12.) / 7.;
        for (value, hz) in cab
            .eq
            .iter_mut()
            .zip(["80", "160", "315", "630", "1.25k", "2.5k", "5k"])
        {
            ui.allocate_ui_with_layout(
                Vec2::new(width, 166.),
                Layout::top_down(Align::Center),
                |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().button_padding.x = 2.;
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.spacing_mut().slider_width = 116.;
                    ui.spacing_mut().interact_size.x = 26.;
                    ui.label(mono(hz, 11., MUTED));
                    let response = ui.add(
                        egui::Slider::new(value, -12.0..=12.0)
                            .vertical()
                            .show_value(false)
                            .step_by(0.1),
                    );
                    let rect = response.rect;
                    let y = rect.center().y;
                    ui.painter()
                        .hline(rect.left() - 4.0..=rect.left(), y, Stroke::new(1., MUTED));
                    ui.painter()
                        .hline(rect.right()..=rect.right() + 4., y, Stroke::new(1., MUTED));
                    if response.double_clicked() {
                        *value = 0.;
                    }
                    response.on_hover_text(format!("{hz} Hz · 双击归零"));
                    ui.add(
                        egui::DragValue::new(value)
                            .range(-12.0..=12.0)
                            .speed(0.1)
                            .fixed_decimals(1),
                    );
                },
            );
        }
    });
    tool_label(ui, "双击推子归零，点击数值微调。箱体旁通时 EQ 仍生效。");
}
