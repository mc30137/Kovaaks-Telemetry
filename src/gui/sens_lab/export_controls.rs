//! 纯客观灵敏度裁判包导出按钮与反馈。只接收硬件客观数据及分桶统计。
use super::*;

pub(super) fn render_export_buttons(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    lang: UiLang,
    save_dir: &Path,
    hw_ctx: &HardwareContextExport,
    buckets: &[SensBucketMetrics],
    feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) {
    // 使用缩放后可用的逻辑宽度。两项放不下时各占一行，更窄时允许按钮内换行。
    let button_text = |text: RichText| {
        egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Wrap),
            (ui.available_width() - 2.0 * ui.spacing().button_padding.x).max(1.0),
            egui::TextStyle::Button,
        )
    };
    let export = button_text(
        RichText::new(tr(
            lang,
            "导出客观 AI 裁判包 (.md)",
            "Export Objective AI Packet (.md)",
        ))
        .size(12.0)
        .bold()
        .color(palette::on_accent_text()),
    );
    let copy = button_text(
        RichText::new(tr(lang, "复制客观包给网页 AI", "Copy Packet for Web AI"))
            .size(12.0)
            .color(palette::TEXT_PRIMARY),
    );
    let pair_width = export.size().x + copy.size().x
        + 4.0 * ui.spacing().button_padding.x
        + ui.spacing().item_spacing.x;
    let stacked = pair_width > ui.available_width();
    let min_size = Vec2::new(if stacked { ui.available_width() } else { 0.0 }, 30.0);
    let export_btn = egui::Button::new(export)
        .fill(palette::accent())
        .rounding(Rounding::same(8.0))
        .min_size(min_size);
    if ui.add(export_btn).on_hover_text(tr(
        lang,
        "【给玩家与 AI 教练用】把各档灵敏度的纯客观 3D 力学数据导出为 .md 文件并复制到剪贴板，方便发给网页端 Gemini / ChatGPT / Claude 或本地 AI 教练当你的灵敏度裁判。",
        "For players: export pure objective 3D sensitivity data as .md and copy to clipboard for Web AI (Gemini/ChatGPT/Claude) or local AI Coach.",
    )).clicked() {
        let md = build_objective_ai_sensitivity_packet(hw_ctx, buckets);
        match export_objective_sensitivity_packet_to_disk(save_dir, &md) {
            Ok(path) => {
                ctx.copy_text(md);
                *feedback = Some((
                    true,
                    format!(
                        "{} ({})",
                        tr(
                            lang,
                            "已导出纯客观灵敏度包并复制到剪贴板",
                            "Objective packet exported & copied to clipboard",
                        ),
                        path.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("sens_audit.md")
                    ),
                    Some(path),
                ));
            }
            Err(e) => {
                *feedback = Some((false, e, None));
            }
        }
    }

    // 仅复制纯客观 Markdown 到剪贴板
    let copy_btn = egui::Button::new(copy)
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(Rounding::same(8.0))
        .min_size(min_size);
    if ui.add(copy_btn).on_hover_text(tr(
        lang,
        "【给玩家与网页 AI 用】一键复制纯客观灵敏度数据表格，直接粘贴到网页版 Gemini / ChatGPT / Claude 里，让外部大模型帮你做深度灵敏度复盘（不含本地主观推荐）。",
        "For players: copy pure objective sensitivity table and paste directly into Web Gemini / ChatGPT / Claude for unbiased AI review.",
    )).clicked() {
        let md = build_objective_ai_sensitivity_packet(hw_ctx, buckets);
        ctx.copy_text(md);
        *feedback = Some((
            true,
            tr(
                lang,
                "已复制纯客观灵敏度裁判数据包，可直接粘贴给网页端 Gemini / ChatGPT / Claude！",
                "Copied strictly objective sensitivity packet — paste directly into Web Gemini / ChatGPT / Claude!",
            )
            .to_string(),
            None,
        ));
    }
}

pub(super) fn render_export_feedback(
    ui: &mut egui::Ui,
    lang: UiLang,
    save_dir: &Path,
    feedback: &Option<(bool, String, Option<PathBuf>)>,
) {
    // 操作反馈条（带一键定位导出文件）
    if let Some((ok, msg, file_path)) = feedback.clone() {
        ui.add_space(6.0);
        let accent = if ok { palette::GREEN } else { palette::RED };
        crate::gui::widgets::show_tinted_notice(ui, accent, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&msg).size(11.5).color(accent));
                if let Some(p) = file_path {
                    if ui
                        .small_button(tr(lang, "打开导出文件位置", "Reveal Exported File"))
                        .clicked()
                    {
                        let dir = p.parent().unwrap_or(save_dir);
                        let _ = open_folder_or_select_file(dir, Some(&p));
                    }
                }
            });
        });
    }
}
