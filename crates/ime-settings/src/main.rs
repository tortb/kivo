//! `ime-settings` 进程入口：一个独立的 egui 设置窗口。
//!
//! 它只编辑 `theme.toml` 与用户词典文件；输入法主进程靠 mtime 热重载。
//! 候选窗渲染与这里完全隔离，打开/关闭本进程不影响按键路径。

use std::path::PathBuf;

use eframe::egui;
use ime_config::{DefaultMode, LogLevel, PunctuationStyle};
use ime_settings::{
    builtin_dict_info, load_user_dict, migrate_legacy_user_dict, save_user_dict, user_dict_path,
    validate_user_word, DictInfo, SettingsModel, UserWord,
};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 760.0])
            .with_min_inner_size([760.0, 560.0])
            .with_title("Kivo 设置"),
        ..Default::default()
    };
    eframe::run_native(
        "Kivo 设置",
        options,
        Box::new(|cc| Ok(Box::new(SettingsApp::new(cc)))),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Input,
    Fuzzy,
    Dictionary,
    Appearance,
    Advanced,
    About,
}

struct SettingsApp {
    model: SettingsModel,
    tab: Tab,
    status: Option<(String, bool)>,
    stats: Option<DictInfo>,
    user_words: Vec<UserWord>,
    user_dict_error: Option<String>,
    new_text: String,
    new_pinyin: String,
    new_weight: String,
    import_path: String,
    export_path: String,
    confirm_reset: bool,
    last_scheme: String,
    screenshot: Option<PathBuf>,
    frames: u32,
    shot_sent: bool,
}

impl SettingsApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_cjk_font(&cc.egui_ctx);
        let model = SettingsModel::load();
        let status = model.load_error.as_ref().map(|e| {
            (
                format!("配置损坏：{e}（当前显示默认值；保存会覆盖原文件）"),
                false,
            )
        });
        migrate_legacy_user_dict();
        let path = user_dict_path();
        let (user_words, user_dict_error) = match load_user_dict(&path) {
            Ok((words, warnings)) => (words, (!warnings.is_empty()).then(|| warnings.join("；"))),
            Err(e) => (Vec::new(), Some(e)),
        };
        let dark = model.config.resolve_theme(None).name == "dark";
        apply_visuals(&cc.egui_ctx, dark);
        let last_scheme = model.config.theme.ui.color_scheme.clone();
        let screenshot = std::env::var_os("KIVO_SETTINGS_SCREENSHOT").map(PathBuf::from);
        Self {
            model,
            tab: Tab::Input,
            status,
            stats: builtin_dict_info(),
            user_words,
            user_dict_error,
            new_text: String::new(),
            new_pinyin: String::new(),
            new_weight: "10".to_string(),
            import_path: String::new(),
            export_path: path.to_string_lossy().to_string(),
            confirm_reset: false,
            last_scheme,
            screenshot,
            frames: 0,
            shot_sent: false,
        }
    }

    fn save(&mut self) {
        match self.model.save() {
            Ok(()) => {
                self.model.warnings = self.model.config.warnings();
                self.status = Some((
                    "已保存；输入法会在 1 秒内热重载，无需重启。".to_string(),
                    true,
                ));
            }
            Err(e) => self.status = Some((format!("保存失败：{e}"), false)),
        }
    }

    fn reload(&mut self) {
        self.model.reload();
        if self.model.load_error.is_some() {
            self.status = Some(("重新加载失败；保留当前编辑内容。".to_string(), false));
        } else {
            self.status = Some(("已从磁盘重新加载。".to_string(), true));
        }
    }

    fn persist_user_dict(&mut self) {
        match save_user_dict(&user_dict_path(), &self.user_words) {
            Ok(()) => {
                self.user_dict_error = None;
                self.status = Some((
                    format!("用户词典已保存（{} 条）。", self.user_words.len()),
                    true,
                ));
            }
            Err(e) => self.user_dict_error = Some(e),
        }
    }

    fn add_user_word(&mut self) {
        let weight = self.new_weight.trim().parse().unwrap_or(1);
        let word = UserWord {
            text: self.new_text.trim().to_string(),
            pinyin: self.new_pinyin.trim().to_string(),
            weight,
        };
        if let Err(e) = validate_user_word(&word) {
            self.user_dict_error = Some(e);
            return;
        }
        if self
            .user_words
            .iter()
            .any(|w| w.text == word.text && w.pinyin == word.pinyin)
        {
            self.user_dict_error = Some("这个词条已经在词典里了".to_string());
            return;
        }
        self.user_words.push(word);
        self.new_text.clear();
        self.new_pinyin.clear();
        self.persist_user_dict();
    }

    fn import_user_dict(&mut self) {
        let path = PathBuf::from(self.import_path.trim());
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let (words, warnings) = ime_settings::parse_user_dict(&text);
                let before = self.user_words.len();
                for word in words {
                    if !self
                        .user_words
                        .iter()
                        .any(|w| w.text == word.text && w.pinyin == word.pinyin)
                    {
                        self.user_words.push(word);
                    }
                }
                self.persist_user_dict();
                let added = self.user_words.len() - before;
                self.status = Some((
                    format!(
                        "导入完成：新增 {added} 条{}",
                        if warnings.is_empty() {
                            String::new()
                        } else {
                            format!("（跳过 {} 行）", warnings.len())
                        }
                    ),
                    true,
                ));
            }
            Err(e) => self.user_dict_error = Some(format!("读不了 {}: {e}", path.display())),
        }
    }

    fn export_user_dict(&mut self) {
        let path = PathBuf::from(self.export_path.trim());
        match save_user_dict(&path, &self.user_words) {
            Ok(()) => {
                self.status = Some((format!("已导出到 {}", path.display()), true));
            }
            Err(e) => self.user_dict_error = Some(e),
        }
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let scheme = self.model.config.theme.ui.color_scheme.clone();
        if scheme != self.last_scheme {
            self.last_scheme = scheme;
            let dark = self.model.config.resolve_theme(None).name == "dark";
            apply_visuals(ctx, dark);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
            self.save();
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("Kivo 设置");
                ui.separator();
                ui.label(
                    egui::RichText::new(self.model.path.display().to_string())
                        .small()
                        .weak(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("保存并应用").clicked() {
                        self.save();
                    }
                    if ui.button("重新加载").clicked() {
                        self.reload();
                    }
                    ui.label(egui::RichText::new("Ctrl+S").small().weak());
                });
            });
            if let Some(error) = &self.model.load_error {
                ui.colored_label(
                    egui::Color32::from_rgb(220, 80, 80),
                    format!("配置加载失败：{error}"),
                );
            }
            for warning in &self.model.warnings {
                ui.colored_label(
                    egui::Color32::from_rgb(200, 140, 40),
                    format!("提示：{warning}"),
                );
            }
            if let Some((text, ok)) = &self.status {
                let color = if *ok {
                    egui::Color32::from_rgb(60, 160, 90)
                } else {
                    egui::Color32::from_rgb(210, 80, 70)
                };
                ui.colored_label(color, text);
            }
            ui.add_space(4.0);
        });

        egui::SidePanel::left("nav")
            .exact_width(150.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                for (tab, label) in [
                    (Tab::Input, "输入"),
                    (Tab::Fuzzy, "模糊音"),
                    (Tab::Dictionary, "词库"),
                    (Tab::Appearance, "外观"),
                    (Tab::Advanced, "高级"),
                    (Tab::About, "关于"),
                ] {
                    if ui
                        .selectable_label(self.tab == tab, egui::RichText::new(label).size(16.0))
                        .clicked()
                    {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Input => self.input_tab(ui),
                Tab::Fuzzy => self.fuzzy_tab(ui),
                Tab::Dictionary => self.dictionary_tab(ui),
                Tab::Appearance => self.appearance_tab(ui),
                Tab::Advanced => self.advanced_tab(ui),
                Tab::About => about_tab(ui),
            });
        });

        self.maybe_screenshot(ctx);
    }
}

impl SettingsApp {
    /// `KIVO_SETTINGS_SCREENSHOT=<png>`：第 3 帧请求截图、保存后退出。
    ///
    /// 只用于无头验证与文档存档；正常启动不触发。
    fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else {
            return;
        };
        self.frames += 1;
        if self.frames >= 3 && !self.shot_sent {
            self.shot_sent = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let image = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            let (w, h) = (image.size[0] as u32, image.size[1] as u32);
            let rgba: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|color| color.to_array())
                .collect();
            match image::RgbaImage::from_raw(w, h, rgba) {
                Some(buffer) => match buffer.save(&path) {
                    Ok(()) => eprintln!("截图已保存: {}", path.display()),
                    Err(e) => eprintln!("截图保存失败 {}: {e}", path.display()),
                },
                None => eprintln!("截图缓冲尺寸不对: {w}×{h}"),
            }
            self.screenshot = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint();
        }
    }

    fn input_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("输入");
        ui.separator();
        ui.label("每页候选数");
        let mut follow = self.model.config.input.page_size.is_none();
        if ui.checkbox(&mut follow, "跟随主题几何（默认 8）").changed() {
            self.model.config.input.page_size = if follow {
                None
            } else {
                Some(self.model.config.page_size() as u8)
            };
        }
        if let Some(size) = &mut self.model.config.input.page_size {
            ui.add(egui::Slider::new(size, 1..=9).text("条 / 页"));
        }
        ui.add_space(8.0);

        ui.label("默认输入模式（下次启动）");
        let mode_text = match self.model.config.input.default_mode {
            DefaultMode::Chinese => "中文",
            DefaultMode::English => "英文",
        };
        egui::ComboBox::from_id_salt("default_mode")
            .selected_text(mode_text)
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut self.model.config.input.default_mode,
                    DefaultMode::Chinese,
                    "中文",
                );
                ui.selectable_value(
                    &mut self.model.config.input.default_mode,
                    DefaultMode::English,
                    "英文",
                );
            });
        ui.add_space(8.0);

        ui.label("中文标点");
        let punct_text = match self.model.config.input.punctuation {
            PunctuationStyle::Fullwidth => "全角（，。？）",
            PunctuationStyle::Halfwidth => "半角（,.?）",
        };
        egui::ComboBox::from_id_salt("punctuation")
            .selected_text(punct_text)
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut self.model.config.input.punctuation,
                    PunctuationStyle::Fullwidth,
                    "全角（，。？）",
                );
                ui.selectable_value(
                    &mut self.model.config.input.punctuation,
                    PunctuationStyle::Halfwidth,
                    "半角（,.?）",
                );
            });
        ui.checkbox(
            &mut self.model.config.theme.ui.punctuation_commits_candidate,
            "组合中按标点：先上屏高亮候选，再跟标点",
        );
        ui.add_space(8.0);

        let mut shift = self.model.config.keys.shifts_mode();
        if ui.checkbox(&mut shift, "Shift 单击切换中 / 英").changed() {
            self.model.config.keys.toggle_mode = if shift {
                vec!["Shift".to_string()]
            } else {
                Vec::new()
            };
        }
        ui.label(
            egui::RichText::new("当前引擎只支持 Shift 单击；其它键先记在配置里，暂不生效。")
                .small()
                .weak(),
        );
        ui.add_space(8.0);

        ui.label("翻页键（每行一个键名，可增删）");
        edit_key_list(ui, "下一页", &mut self.model.config.keys.next_page);
        edit_key_list(ui, "上一页", &mut self.model.config.keys.prev_page);
        ui.add_space(8.0);
        ui.label("可选快捷选词");
        edit_optional_key(ui, "选第二个", &mut self.model.config.keys.select_second);
        edit_optional_key(ui, "选第三个", &mut self.model.config.keys.select_third);
    }

    fn fuzzy_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("模糊音");
        ui.separator();
        ui.label("默认打开前后鼻音与平翘舌；所有开关保存后立即生效，无需重启。");
        ui.add_space(6.0);
        egui::Grid::new("fuzzy_grid")
            .num_columns(2)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                ui.checkbox(
                    &mut self.model.config.fuzzy.n_ng,
                    "n / ng（前后鼻音总开关）",
                );
                ui.label(
                    egui::RichText::new("打开时覆盖下面三项；关掉后可按韵母细分")
                        .small()
                        .weak(),
                );
                ui.end_row();
                let nasal_detail = !self.model.config.fuzzy.n_ng;
                ui.add_enabled(
                    nasal_detail,
                    egui::Checkbox::new(&mut self.model.config.fuzzy.an_ang, "an / ang"),
                );
                ui.end_row();
                ui.add_enabled(
                    nasal_detail,
                    egui::Checkbox::new(&mut self.model.config.fuzzy.en_eng, "en / eng"),
                );
                ui.end_row();
                ui.add_enabled(
                    nasal_detail,
                    egui::Checkbox::new(&mut self.model.config.fuzzy.in_ing, "in / ing"),
                );
                ui.end_row();
                ui.checkbox(&mut self.model.config.fuzzy.l_n, "l / n（边鼻音）");
                ui.end_row();
                ui.checkbox(&mut self.model.config.fuzzy.z_zh, "z / zh");
                ui.end_row();
                ui.checkbox(&mut self.model.config.fuzzy.c_ch, "c / ch");
                ui.end_row();
                ui.checkbox(&mut self.model.config.fuzzy.s_sh, "s / sh");
                ui.end_row();
                ui.checkbox(&mut self.model.config.fuzzy.f_h, "f / h（唇齿音）");
                ui.end_row();
            });
        ui.add_space(8.0);
        ui.add(
            egui::Slider::new(&mut self.model.config.fuzzy.penalty, 0.0..=4.0)
                .step_by(0.1)
                .text("模糊候选惩罚分"),
        );
        ui.label(
            egui::RichText::new("越大越把模糊候选往后排；0 = 不设先验。")
                .small()
                .weak(),
        );
    }

    fn dictionary_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("词库");
        ui.separator();
        match &self.stats {
            Some(info) => {
                ui.label(format!("内置词库：{}", info.source));
                ui.label(format!(
                    "{} 条 / {:.1} MB",
                    info.entries,
                    info.bytes as f64 / 1e6
                ));
                ui.label(
                    egui::RichText::new(info.path.display().to_string())
                        .small()
                        .weak(),
                );
            }
            None => {
                ui.colored_label(
                    egui::Color32::from_rgb(200, 140, 40),
                    "没有找到内置词库；开发环境先跑 scripts/fetch-rime-ice.sh 与 ime-dict-tool build。",
                );
            }
        }
        ui.label(
            egui::RichText::new(
                "词库更新方式：重新构建 .ridx 后替换安装目录里的文件，重启输入法进程。",
            )
            .small()
            .weak(),
        );
        ui.add_space(12.0);

        ui.heading("用户词典");
        ui.label(
            egui::RichText::new(format!("文件：{}", user_dict_path().display()))
                .small()
                .weak(),
        );
        if let Some(error) = &self.user_dict_error {
            ui.colored_label(egui::Color32::from_rgb(210, 80, 70), error);
        }
        ui.label(format!(
            "共 {} 条。此处只管理词条；排序学习在阶段 5 接入。",
            self.user_words.len()
        ));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_text)
                    .hint_text("词条")
                    .desired_width(140.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.new_pinyin)
                    .hint_text("拼音，如 ni hao")
                    .desired_width(160.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.new_weight)
                    .hint_text("权重")
                    .desired_width(60.0),
            );
            if ui.button("添加").clicked() {
                self.add_user_word();
            }
            if ui.button("保存词典").clicked() {
                self.persist_user_dict();
            }
        });
        ui.add_space(6.0);
        let mut remove = None;
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .id_salt("user_words")
            .show(ui, |ui| {
                egui::Grid::new("user_words_grid")
                    .num_columns(4)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("词条");
                        ui.strong("拼音");
                        ui.strong("权重");
                        ui.strong("");
                        ui.end_row();
                        for (i, word) in self.user_words.iter_mut().enumerate() {
                            ui.text_edit_singleline(&mut word.text);
                            ui.text_edit_singleline(&mut word.pinyin);
                            ui.add(egui::DragValue::new(&mut word.weight).range(1..=999_999));
                            if ui.button("删除").clicked() {
                                remove = Some(i);
                            }
                            ui.end_row();
                        }
                    });
            });
        if let Some(i) = remove {
            self.user_words.remove(i);
            self.persist_user_dict();
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.import_path)
                    .hint_text("要导入的 TSV 路径")
                    .desired_width(320.0),
            );
            if ui.button("导入").clicked() {
                self.import_user_dict();
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.export_path)
                    .hint_text("导出到")
                    .desired_width(320.0),
            );
            if ui.button("导出").clicked() {
                self.export_user_dict();
            }
        });
    }

    fn appearance_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("外观");
        ui.separator();
        ui.label("配色");
        let scheme = self.model.config.theme.ui.color_scheme.clone();
        egui::ComboBox::from_id_salt("color_scheme")
            .selected_text(match scheme.as_str() {
                "dark" => "深色",
                "light" => "浅色",
                _ => "跟随系统",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut self.model.config.theme.ui.color_scheme,
                    "auto".to_string(),
                    "跟随系统",
                );
                ui.selectable_value(
                    &mut self.model.config.theme.ui.color_scheme,
                    "dark".to_string(),
                    "深色",
                );
                ui.selectable_value(
                    &mut self.model.config.theme.ui.color_scheme,
                    "light".to_string(),
                    "浅色",
                );
            });
        ui.checkbox(
            &mut self.model.config.theme.ui.show_comment,
            "显示候选词的拼音注释",
        );
        ui.checkbox(
            &mut self.model.config.theme.ui.show_committed,
            "部分上屏后显示已上屏片段",
        );
        ui.add(
            egui::Slider::new(&mut self.model.config.theme.ui.opacity, 0.2..=1.0)
                .step_by(0.05)
                .text("窗口底不透明度"),
        );
        ui.add_space(8.0);
        egui::CollapsingHeader::new("深色主题")
            .default_open(true)
            .show(ui, |ui| edit_theme(ui, &mut self.model.config.theme.dark));
        egui::CollapsingHeader::new("浅色主题")
            .show(ui, |ui| edit_theme(ui, &mut self.model.config.theme.light));
    }

    fn advanced_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("高级");
        ui.separator();
        ui.label("日志级别");
        let level = self.model.config.advanced.log_level;
        egui::ComboBox::from_id_salt("log_level")
            .selected_text(match level {
                LogLevel::Error => "只记错误",
                LogLevel::Warn => "警告",
                LogLevel::Info => "信息（默认）",
                LogLevel::Debug => "调试",
            })
            .show_ui(ui, |ui| {
                for (value, label) in [
                    (LogLevel::Error, "只记错误"),
                    (LogLevel::Warn, "警告"),
                    (LogLevel::Info, "信息（默认）"),
                    (LogLevel::Debug, "调试"),
                ] {
                    ui.selectable_value(&mut self.model.config.advanced.log_level, value, label);
                }
            });
        ui.checkbox(
            &mut self.model.config.advanced.perf_stats,
            "记录逐帧耗时（等价于 KIVO_TRACE=1）",
        );
        ui.add_space(16.0);
        ui.label(
            egui::RichText::new(format!(
                "配置格式版本 {}；程序版本 {}",
                ime_settings::displayed_config_version(),
                env!("CARGO_PKG_VERSION")
            ))
            .small()
            .weak(),
        );
        ui.add_space(16.0);
        ui.heading("重置");
        ui.label("把配置恢复成内置默认值（不会动用户词典）。");
        ui.checkbox(&mut self.confirm_reset, "我确认要恢复全部默认设置");
        if ui
            .add_enabled(self.confirm_reset, egui::Button::new("恢复默认并保存"))
            .clicked()
        {
            self.model.reset();
            self.confirm_reset = false;
            self.save();
        }
    }
}

fn about_tab(ui: &mut egui::Ui) {
    ui.heading("关于 Kivo");
    ui.separator();
    ui.label(format!("版本 {}", env!("CARGO_PKG_VERSION")));
    ui.label("Linux / Wayland 原生中文拼音输入法；词库来自 rime-ice。");
    ui.add_space(8.0);
    ui.separator();
    ui.label(egui::RichText::new(ime_settings::ACKNOWLEDGEMENTS).monospace());
}

fn edit_key_list(ui: &mut egui::Ui, label: &str, keys: &mut Vec<String>) {
    ui.horizontal(|ui| {
        ui.label(label);
        let mut remove = None;
        for (i, key) in keys.iter_mut().enumerate() {
            ui.add(
                egui::TextEdit::singleline(key)
                    .desired_width(90.0)
                    .hint_text("键名"),
            );
            if ui.small_button("×").clicked() {
                remove = Some(i);
            }
        }
        if ui.small_button("+").clicked() {
            keys.push(String::new());
        }
        if let Some(i) = remove {
            keys.remove(i);
        }
    });
}

fn edit_optional_key(ui: &mut egui::Ui, label: &str, key: &mut Option<String>) {
    ui.horizontal(|ui| {
        let mut enabled = key.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *key = enabled.then(String::new);
        }
        if let Some(name) = key {
            ui.add(egui::TextEdit::singleline(name).desired_width(90.0));
            if ui.small_button("×").clicked() {
                *key = None;
            }
        }
    });
}

fn edit_theme(ui: &mut egui::Ui, theme: &mut ime_ui::theme::Theme) {
    ui.add(
        egui::Slider::new(&mut theme.font.preedit_px, 10.0..=32.0)
            .step_by(0.5)
            .text("输入条字号"),
    );
    ui.add(
        egui::Slider::new(&mut theme.font.item_px, 9.0..=28.0)
            .step_by(0.5)
            .text("候选字号"),
    );
    ui.add(
        egui::Slider::new(&mut theme.geometry.bar_radius, 0.0..=40.0)
            .step_by(0.5)
            .text("圆角"),
    );
    ui.add(
        egui::Slider::new(&mut theme.geometry.item_pad_x, 4.0..=24.0)
            .step_by(0.5)
            .text("候选内边距"),
    );
    ui.add(
        egui::Slider::new(&mut theme.geometry.item_gap, 0.0..=12.0)
            .step_by(0.5)
            .text("候选间距"),
    );
    ui.add(
        egui::Slider::new(&mut theme.geometry.max_w, 300.0..=1600.0)
            .step_by(10.0)
            .text("最大宽度"),
    );
    ui.checkbox(&mut theme.motion.animations, "启用动效");
    ui.add(egui::TextEdit::singleline(&mut theme.font.cjk.join(", ")).hint_text("中文字体"));
    ui.label(
        egui::RichText::new(format!("字体回退：{}", theme.font.cjk.join(" → ")))
            .small()
            .weak(),
    );
}

fn apply_visuals(ctx: &egui::Context, dark: bool) {
    ctx.set_visuals(if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
}

/// 把随包 Noto Sans CJK 装进 egui；找不到就退回 egui 默认字体（中文会显示方块）。
fn install_cjk_font(ctx: &egui::Context) {
    let Some(dir) = cjk_font_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    // 系统 Noto 目录有十来个 TTC 字重；全装进 egui 会白吃几百 MB。只取一个：
    // 优先文件名带 `Regular` 的，否则按名字取第一个。
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            matches!(ext.as_str(), "ttf" | "otf" | "ttc")
        })
        .collect();
    candidates.sort_by_key(|path| {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        (!name.contains("Regular"), name.to_string())
    });
    let Some(path) = candidates.into_iter().next() else {
        return;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("cjk")
        .to_string();
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        name.clone(),
        std::sync::Arc::new(egui::FontData::from_owned(bytes)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push(name.clone());
    }
    ctx.set_fonts(fonts);
}

fn cjk_font_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KIVO_CJK_FONTS") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    for candidate in [
        "/usr/share/kivo/fonts/cjk",
        "/usr/share/fonts/opentype/noto",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/cjk"),
    ] {
        let path = PathBuf::from(candidate);
        if path.is_dir() {
            return Some(path);
        }
    }
    None
}
