use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use anyhow::Result;
use chrono::NaiveDate;
use native_windows_derive::NwgUi;
use native_windows_gui as nwg;
use nwg::NativeUi;

use crate::config::{Coefficient, Config, Meter, Organization};
use crate::export::xml80020::XmlMode;
use crate::model::Month;
use crate::poll::{PollPeriod, PollProgress};
use crate::{db, ops, poll};

pub enum Task {
    Poll(PollPeriod, Option<String>),
    ExportXml(Month, XmlMode, Option<String>),
    ExportProfiles(Month, Option<String>),
    ExportMaximums(Month, bool, Option<String>),
    ExportAll(Month, bool),
    RefreshCoverage(Month),
    ImportHtml(PathBuf),
}

pub enum TaskMsg {
    Log(String),
    Progress(u32, String),
    Done(String),
    Failed(String),
    Coverage(CoverageRows),
}

pub type CoverageRows = Vec<(String, Vec<(String, String)>)>;

const ALL_METERS: &str = "Все счётчики";

#[derive(Default, NwgUi)]
pub struct App {
    #[nwg_control(size: (1020, 760), position: (180, 80), title: "Меркурий — снятие показаний и отчёты МЭС v1.3", flags: "WINDOW|VISIBLE|MINIMIZE_BOX|MAXIMIZE_BOX|RESIZABLE")]
    #[nwg_events(OnInit: [App::setup], OnWindowClose: [App::exit], OnResize: [App::relayout])]
    window: nwg::Window,

    #[nwg_resource(family: "Segoe UI", size: 16)]
    font: nwg::Font,

    #[nwg_control(parent: window, flags: "VISIBLE")]
    tabs: nwg::TabsContainer,

    // ---- Вкладка «Опрос счётчиков» ----
    #[nwg_control(text: "Опрос счётчиков", parent: tabs)]
    tab_poll: nwg::Tab,

    // Подключение
    #[nwg_control(text: "COM-порт:", parent: tab_poll, position: (16, 16), size: (80, 24), font: Some(&data.font))]
    lbl_port: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (96, 13), size: (130, 300), font: Some(&data.font))]
    cmb_port: nwg::ComboBox<String>,
    #[nwg_control(text: "Обновить", parent: tab_poll, position: (232, 11), size: (100, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::refresh_ports])]
    btn_ports_refresh: nwg::Button,
    #[nwg_control(text: "Скорость:", parent: tab_poll, position: (348, 16), size: (75, 24), font: Some(&data.font))]
    lbl_baud: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (424, 13), size: (90, 200), collection: vec!["9600", "4800", "2400", "1200", "19200", "38400", "57600", "115200"], selected_index: Some(0), font: Some(&data.font))]
    cmb_baud: nwg::ComboBox<&'static str>,
    #[nwg_control(text: "Сохранить подключение", parent: tab_poll, position: (528, 11), size: (190, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::save_connection])]
    btn_save_conn: nwg::Button,

    // Список счётчиков + редактор
    #[nwg_control(text: "Счётчики (настройки хранятся в базе):", parent: tab_poll, position: (16, 50), size: (350, 22), font: Some(&data.font))]
    lbl_meters: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (16, 74), size: (560, 130), list_style: nwg::ListViewStyle::Detailed,
        ex_flags: nwg::ListViewExFlags::GRID | nwg::ListViewExFlags::FULL_ROW_SELECT)]
    #[nwg_events(OnListViewClick: [App::meter_selection_changed(SELF, EVT, EVT_DATA)], OnListViewItemChanged: [App::meter_selection_changed(SELF, EVT, EVT_DATA)])]
    lv_meters: nwg::ListView,

    #[nwg_control(text: "Добавить", parent: tab_poll, position: (590, 74), size: (120, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::meter_add])]
    btn_meter_add: nwg::Button,
    #[nwg_control(text: "Сохранить изменения", parent: tab_poll, position: (590, 110), size: (160, 30), enabled: false, font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::meter_save])]
    btn_meter_save: nwg::Button,
    #[nwg_control(text: "Удалить", parent: tab_poll, position: (590, 146), size: (120, 30), enabled: false, font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::meter_delete])]
    btn_meter_del: nwg::Button,
    #[nwg_control(text: "Организации (ИНН)…", parent: tab_poll, position: (590, 182), size: (160, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::org_edit])]
    btn_org: nwg::Button,

    // Редактор выбранного счётчика
    #[nwg_control(text: "Серийный:", parent: tab_poll, position: (16, 214), size: (80, 22), font: Some(&data.font))]
    lbl_serial: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (100, 211), size: (110, 26), flags: "VISIBLE|DISABLED", font: Some(&data.font))]
    txt_serial: nwg::TextInput,
    #[nwg_control(text: "Адрес:", parent: tab_poll, position: (224, 214), size: (55, 22), font: Some(&data.font))]
    lbl_addr: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (280, 211), size: (60, 26), flags: "VISIBLE|DISABLED", font: Some(&data.font))]
    txt_addr: nwg::TextInput,
    #[nwg_control(text: "Пароль:", parent: tab_poll, position: (354, 214), size: (65, 22), font: Some(&data.font))]
    lbl_pass: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (420, 211), size: (90, 26), flags: "VISIBLE|DISABLED", font: Some(&data.font))]
    txt_pass: nwg::TextInput,
    #[nwg_control(text: "K трансф.:", parent: tab_poll, position: (524, 214), size: (80, 22), font: Some(&data.font))]
    lbl_coef: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (606, 211), size: (80, 26), flags: "VISIBLE|DISABLED", font: Some(&data.font))]
    txt_coef: nwg::TextInput,

    #[nwg_control(text: "ИНН:", parent: tab_poll, position: (16, 248), size: (80, 22), font: Some(&data.font))]
    lbl_inn: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (100, 245), size: (200, 200), enabled: false, font: Some(&data.font))]
    cmb_inn: nwg::ComboBox<String>,
    #[nwg_control(text: "Название точки:", parent: tab_poll, position: (314, 248), size: (120, 22), font: Some(&data.font))]
    lbl_point: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (436, 245), size: (250, 26), flags: "VISIBLE|DISABLED", font: Some(&data.font))]
    txt_point: nwg::TextInput,

    // Период и запуск
    #[nwg_control(text: "Период:", parent: tab_poll, position: (16, 288), size: (60, 24), font: Some(&data.font))]
    lbl_period: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (80, 285), size: (210, 200), collection: vec!["Прошлый месяц", "Текущий месяц", "За всё время (120 дней)", "Выбранный период"], selected_index: Some(0), font: Some(&data.font))]
    #[nwg_events(OnComboxBoxSelection: [App::period_changed])]
    cmb_period: nwg::ComboBox<&'static str>,
    #[nwg_control(text: "С:", parent: tab_poll, position: (304, 288), size: (24, 24), font: Some(&data.font))]
    lbl_from: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (330, 285), size: (105, 26), font: Some(&data.font))]
    txt_from: nwg::TextInput,
    #[nwg_control(text: "По:", parent: tab_poll, position: (444, 288), size: (30, 24), font: Some(&data.font))]
    lbl_to: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (478, 285), size: (105, 26), font: Some(&data.font))]
    txt_to: nwg::TextInput,

    #[nwg_control(text: "Опрашивать:", parent: tab_poll, position: (16, 324), size: (100, 24), font: Some(&data.font))]
    lbl_poll_meter: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (116, 321), size: (240, 400), font: Some(&data.font))]
    #[nwg_events(OnComboxBoxSelection: [App::poll_meter_changed])]
    cmb_poll_meter: nwg::ComboBox<String>,

    #[nwg_control(text: "Начать опрос", parent: tab_poll, position: (600, 282), size: (170, 38), enabled: false, font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_poll])]
    btn_poll: nwg::Button,
    #[nwg_control(text: "Стоп", parent: tab_poll, position: (780, 282), size: (80, 38), enabled: false, font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_stop])]
    btn_stop: nwg::Button,

    #[nwg_control(text: "После опроса автоматически сформировать отчёты за месяц", parent: tab_poll, position: (16, 356), size: (460, 24), check_state: nwg::CheckBoxState::Checked, font: Some(&data.font))]
    chk_auto_export: nwg::CheckBox,

    #[nwg_control(text: "Готово к опросу", parent: tab_poll, position: (16, 388), size: (700, 22), font: Some(&data.font))]
    lbl_progress: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (730, 386), size: (250, 22), range: 0..100, flags: "VISIBLE")]
    poll_progress: nwg::ProgressBar,

    #[nwg_control(text: "Ход опроса:", parent: tab_poll, position: (16, 418), size: (200, 22), font: Some(&data.font))]
    lbl_poll_log: nwg::Label,
    #[nwg_control(parent: tab_poll, position: (16, 442), size: (964, 200), flags: "VISIBLE|VSCROLL|AUTOVSCROLL", readonly: true, font: Some(&data.font))]
    txt_poll_log: nwg::TextBox,

    // ---- Вкладка «Отчёты» ----
    #[nwg_control(text: "Отчёты", parent: tabs)]
    tab_reports: nwg::Tab,

    #[nwg_control(text: "Месяц (ГГГГ.ММ):", parent: tab_reports, position: (16, 20), size: (130, 24), font: Some(&data.font))]
    lbl_month: nwg::Label,
    #[nwg_control(parent: tab_reports, position: (150, 17), size: (100, 26), font: Some(&data.font))]
    txt_month: nwg::TextInput,

    #[nwg_control(text: "Счётчик:", parent: tab_reports, position: (270, 20), size: (70, 24), font: Some(&data.font))]
    lbl_report_meter: nwg::Label,
    #[nwg_control(parent: tab_reports, position: (344, 17), size: (240, 400), font: Some(&data.font))]
    cmb_report_meter: nwg::ComboBox<String>,

    #[nwg_control(text: "XML по выбранному счётчику", parent: tab_reports, position: (16, 58), size: (230, 34), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_export_xml_single])]
    btn_xml_single: nwg::Button,
    #[nwg_control(text: "Объединённый XML по ИНН", parent: tab_reports, position: (256, 58), size: (220, 34), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_export_xml_combined])]
    btn_xml_combined: nwg::Button,
    #[nwg_control(text: "Профиль JSON/CSV", parent: tab_reports, position: (486, 58), size: (160, 34), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_export_profiles])]
    btn_profiles: nwg::Button,
    #[nwg_control(text: "Максимумы мощности", parent: tab_reports, position: (656, 58), size: (180, 34), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_export_maximums])]
    btn_maximums: nwg::Button,
    #[nwg_control(text: "Всё сразу", parent: tab_reports, position: (846, 58), size: (120, 34), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_export_all])]
    btn_all: nwg::Button,

    #[nwg_control(text: "Разрешить неполный месяц (максимумы)", parent: tab_reports, position: (16, 102), size: (320, 24), font: Some(&data.font))]
    chk_partial: nwg::CheckBox,
    #[nwg_control(text: "Открыть папку отчётов", parent: tab_reports, position: (656, 98), size: (180, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::open_report_folder])]
    btn_open_folder: nwg::Button,

    #[nwg_control(text: "Результат:", parent: tab_reports, position: (16, 134), size: (200, 22), font: Some(&data.font))]
    lbl_result: nwg::Label,
    #[nwg_control(parent: tab_reports, position: (16, 158), size: (964, 460), flags: "VISIBLE|VSCROLL|AUTOVSCROLL", readonly: true, font: Some(&data.font))]
    txt_result: nwg::TextBox,

    // ---- Вкладка «Данные» ----
    #[nwg_control(text: "Данные", parent: tabs)]
    tab_data: nwg::Tab,

    #[nwg_control(text: "Покрытие месяца (записей в сутках; норма 48):", parent: tab_data, position: (16, 20), size: (400, 22), font: Some(&data.font))]
    lbl_coverage: nwg::Label,
    #[nwg_control(text: "Обновить покрытие", parent: tab_data, position: (430, 14), size: (160, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_refresh_coverage])]
    btn_coverage: nwg::Button,
    #[nwg_control(text: "Открыть папку программы", parent: tab_data, position: (600, 14), size: (200, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::open_db_folder])]
    btn_db_folder: nwg::Button,
    #[nwg_control(text: "Импорт старых HTML…", parent: tab_data, position: (810, 14), size: (170, 30), font: Some(&data.font))]
    #[nwg_events(OnButtonClick: [App::do_import_html])]
    btn_import: nwg::Button,

    #[nwg_control(parent: tab_data, position: (16, 54), size: (964, 480), list_style: nwg::ListViewStyle::Detailed,
        ex_flags: nwg::ListViewExFlags::GRID | nwg::ListViewExFlags::FULL_ROW_SELECT)]
    lv_coverage: nwg::ListView,

    #[nwg_control(parent: tab_data, position: (16, 544), size: (964, 60), flags: "VISIBLE|VSCROLL|AUTOVSCROLL", readonly: true, font: Some(&data.font))]
    txt_data_log: nwg::TextBox,

    // ---- Низ окна ----
    #[nwg_control(parent: window, text: "Готово")]
    status: nwg::StatusBar,

    #[nwg_control(parent: window)]
    #[nwg_events(OnNotice: [App::on_task_msg])]
    notice: nwg::Notice,

    folder_dialog: RefCell<nwg::FileDialog>,

    base_dir: RefCell<PathBuf>,
    cfg: RefCell<Config>,
    rx: RefCell<Option<Receiver<TaskMsg>>>,
    tx: RefCell<Option<Sender<TaskMsg>>>,
    busy: RefCell<bool>,
    cancel_flag: RefCell<Option<Arc<AtomicBool>>>,
    last_poll_meter: RefCell<Option<String>>,
    /// Режим редактора счётчика: None — ничего не выбрано (поля заблокированы),
    /// New — добавление нового, Edit(serial) — правка существующего.
    edit_mode: RefCell<EditMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum EditMode {
    #[default]
    None,
    New,
    Edit(String),
}

impl App {
    fn setup(&self) {
        let (tx, rx) = channel();
        *self.tx.borrow_mut() = Some(tx);
        *self.rx.borrow_mut() = Some(rx);

        let base = self.base_dir.borrow().clone();
        let cfg = self.load_or_init_config(&base);
        *self.cfg.borrow_mut() = cfg;

        let now = chrono::Local::now().date_naive();
        let prev = Month::previous(now);
        self.txt_month.set_text(&prev.dir_name());
        self.txt_from.set_text(&prev.first_day().format("%d.%m.%Y").to_string());
        self.txt_to.set_text(&prev.last_day().format("%d.%m.%Y").to_string());
        self.period_changed();

        for (i, (t, w)) in [("Серийный", 110), ("Адрес", 60), ("ИНН", 110), ("Точка учёта", 200), ("K", 70)]
            .iter()
            .enumerate()
        {
            self.lv_meters.insert_column(nwg::InsertListViewColumn {
                index: Some(i as i32),
                fmt: None,
                width: Some(*w),
                text: Some(t.to_string()),
            });
        }
        self.lv_meters.set_headers_enabled(true);
        self.lv_coverage.insert_column(nwg::InsertListViewColumn {
            index: Some(0),
            fmt: None,
            width: Some(110),
            text: Some("Дата".into()),
        });
        self.lv_coverage.set_headers_enabled(true);

        nwg::FileDialog::builder()
            .action(nwg::FileDialogAction::OpenDirectory)
            .title("Выберите папку с HTML-профилями")
            .build(&mut self.folder_dialog.borrow_mut())
            .expect("FileDialog");

        self.refresh_meter_ui();
        self.refresh_ports();
        self.relayout();
        self.do_refresh_coverage();
    }

    /// Конфигурация: БД → миграция config.toml → значения по умолчанию.
    fn load_or_init_config(&self, base: &Path) -> Config {
        let db_path = base.join("mercury.db");
        let conn = match db::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                nwg::modal_error_message(
                    &self.window,
                    "База данных",
                    &format!("Не удалось открыть базу {}:\n{:#}", db_path.display(), e),
                );
                return Config::default_for_base(base);
            }
        };
        match Config::load_from_db(&conn, base) {
            Ok(Some(cfg)) => return cfg,
            Ok(None) => {}
            Err(e) => {
                nwg::modal_error_message(
                    &self.window,
                    "Настройки",
                    &format!("Настройки в базе повреждены:\n{:#}\nБудут использованы значения по умолчанию.", e),
                );
                return Config::default_for_base(base);
            }
        }
        // Миграция со старого config.toml, если он есть рядом
        let toml_path = base.join("config.toml");
        if toml_path.is_file() {
            match Config::load(&toml_path) {
                Ok(mut cfg) => {
                    cfg.fix_base_paths(base);
                    if let Err(e) = cfg.save_to_db(&conn) {
                        nwg::modal_error_message(&self.window, "Настройки", &format!("{:#}", e));
                    } else {
                        nwg::modal_info_message(
                            &self.window,
                            "Настройки перенесены",
                            "Настройки из config.toml перенесены в базу данных.\nФайл config.toml больше не нужен.",
                        );
                    }
                    return cfg;
                }
                Err(e) => {
                    nwg::modal_error_message(
                        &self.window,
                        "config.toml",
                        &format!("Не удалось перенести настройки из config.toml:\n{:#}", e),
                    );
                }
            }
        }
        let cfg = Config::default_for_base(base);
        let _ = cfg.save_to_db(&conn);
        cfg
    }

    fn save_cfg(&self) -> bool {
        let cfg = self.cfg.borrow().clone();
        let result = (|| -> Result<()> {
            let conn = db::open(&cfg.database.path)?;
            cfg.save_to_db(&conn)
        })();
        match result {
            Ok(()) => true,
            Err(e) => {
                nwg::modal_error_message(&self.window, "Сохранение настроек", &format!("{:#}", e));
                false
            }
        }
    }

    fn refresh_meter_ui(&self) {
        let cfg = self.cfg.borrow();
        let bauds = ["9600", "4800", "2400", "1200", "19200", "38400", "57600", "115200"];
        let baud_str = cfg.connection.baud.to_string();
        let idx = bauds.iter().position(|b| *b == baud_str).unwrap_or(0);
        self.cmb_baud.set_selection(Some(idx));

        self.lv_meters.clear();
        for m in &cfg.meter {
            let coef = match &m.transformation_coefficient {
                Coefficient::Value(v) => v.to_string(),
                Coefficient::Auto(_) => "auto".into(),
            };
            self.lv_meters.insert_items_row(
                None,
                &[m.serial.clone(), m.network_address.to_string(), m.inn.clone(), m.point_name.clone(), coef],
            );
        }

        let inns: Vec<String> = cfg.organization.iter().map(|o| format!("{} — {}", o.inn, o.name)).collect();
        self.cmb_inn.set_collection(inns);

        let mut poll_items = vec![ALL_METERS.to_string()];
        poll_items.extend(cfg.meter.iter().map(|m| format!("{} — {}", m.serial, m.point_name)));
        self.cmb_poll_meter.set_collection(poll_items.clone());
        self.cmb_poll_meter.set_selection(Some(0));
        self.cmb_report_meter.set_collection(poll_items);
        self.cmb_report_meter.set_selection(Some(0));

        let n = cfg.meter.len();
        drop(cfg);
        self.set_status(&format!("Счётчиков настроено: {}. Настройки и данные — в mercury.db рядом с программой.", n));
        if n == 0 {
            self.lbl_progress.set_text("Добавьте счётчик («Добавить»), укажите ИНН («Организации»), затем опрос");
        }
        // После перестроения списка выделение сбрасывается — редактор блокируем,
        // если только что не сохраняли счётчика (его выделим отдельно).
        let keep = match &*self.edit_mode.borrow() {
            EditMode::Edit(serial) => self.cfg.borrow().meter.iter().position(|m| &m.serial == serial),
            _ => None,
        };
        match keep {
            Some(row) => {
                self.lv_meters.select_item(row, true);
                self.meter_selected();
            }
            None => self.set_edit_mode(EditMode::None),
        }
        self.poll_meter_changed();
    }

    /// Блокировка/разблокировка редактора и кнопок по режиму.
    fn set_edit_mode(&self, mode: EditMode) {
        let editing = mode != EditMode::None;
        self.txt_serial.set_enabled(editing);
        self.txt_addr.set_enabled(editing);
        self.txt_pass.set_enabled(editing);
        self.txt_coef.set_enabled(editing);
        self.txt_point.set_enabled(editing);
        self.cmb_inn.set_enabled(editing);
        self.btn_meter_save.set_enabled(editing && !*self.busy.borrow());
        self.btn_meter_del.set_enabled(matches!(mode, EditMode::Edit(_)) && !*self.busy.borrow());
        if !editing {
            self.txt_serial.set_text("");
            self.txt_addr.set_text("");
            self.txt_pass.set_text("");
            self.txt_coef.set_text("");
            self.txt_point.set_text("");
            self.cmb_inn.set_selection(None);
        }
        *self.edit_mode.borrow_mut() = mode;
    }

    fn poll_meter_changed(&self) {
        let can = self.cmb_poll_meter.selection().is_some()
            && !self.cfg.borrow().meter.is_empty()
            && !*self.busy.borrow();
        self.btn_poll.set_enabled(can);
    }

    fn meter_from_fields(&self) -> Option<Meter> {
        let serial = self.txt_serial.text().trim().to_string();
        if serial.is_empty() || !serial.chars().all(|c| c.is_ascii_digit()) {
            nwg::modal_error_message(&self.window, "Счётчик", "Серийный номер должен быть числом (например 12345678).");
            return None;
        }
        let addr_text = self.txt_addr.text().trim().to_string();
        let addr: u32 = if addr_text.is_empty() {
            serial.chars().rev().take(2).collect::<String>().chars().rev().collect::<String>().parse().unwrap_or(0)
        } else {
            match addr_text.parse() {
                Ok(v) => v,
                Err(_) => {
                    nwg::modal_error_message(&self.window, "Счётчик", "Сетевой адрес должен быть числом (обычно последние 2 цифры серийного).");
                    return None;
                }
            }
        };
        let coef_text = self.txt_coef.text().trim().to_string();
        let coef = if coef_text.eq_ignore_ascii_case("auto") {
            Coefficient::Auto("auto".into())
        } else {
            match coef_text.parse::<u32>() {
                Ok(v) if v > 0 => Coefficient::Value(v),
                _ => {
                    nwg::modal_error_message(&self.window, "Счётчик", "Коэффициент трансформации — положительное число (например 1500) или auto.");
                    return None;
                }
            }
        };
        let inn = match self.cmb_inn.selection() {
            Some(i) => {
                let cfg = self.cfg.borrow();
                match cfg.organization.get(i) {
                    Some(o) => o.inn.clone(),
                    None => {
                        nwg::modal_error_message(&self.window, "Счётчик", "Выберите ИНН организации.");
                        return None;
                    }
                }
            }
            None => {
                nwg::modal_error_message(&self.window, "Счётчик", "Сначала добавьте организацию: кнопка «Организации (ИНН)…».");
                return None;
            }
        };
        let point = self.txt_point.text().trim().to_string();
        let point = if point.is_empty() { format!("М-234 {}", serial) } else { point };
        let pass = self.txt_pass.text().trim().to_string();
        let pass = if pass.is_empty() { "111111".to_string() } else { pass };
        Some(Meter {
            serial,
            network_address: addr,
            inn,
            model: "M234".into(),
            point_name: point,
            transformation_coefficient: coef,
            session_level: 1,
            password: pass,
            password_type: 0,
        })
    }

    fn fill_meter_fields(&self, m: &Meter) {
        self.txt_serial.set_text(&m.serial);
        self.txt_addr.set_text(&m.network_address.to_string());
        self.txt_pass.set_text(&m.password);
        let coef = match &m.transformation_coefficient {
            Coefficient::Value(v) => v.to_string(),
            Coefficient::Auto(_) => "auto".into(),
        };
        self.txt_coef.set_text(&coef);
        self.txt_point.set_text(&m.point_name);
        let cfg = self.cfg.borrow();
        let idx = cfg.organization.iter().position(|o| o.inn == m.inn);
        self.cmb_inn.set_selection(idx);
    }

    fn meter_selected(&self) {
        self.sync_meter_editor();
    }

    /// Выделение/снятие выделения в списке (в т.ч. Ctrl+клик).
    fn meter_selection_changed(&self, _evt: nwg::Event, _data: &nwg::EventData) {
        self.sync_meter_editor();
    }

    /// Синхронизация редактора с фактическим выделением списка:
    /// нет выделения → поля очищены и заблокированы, кнопки неактивны.
    fn sync_meter_editor(&self) {
        // режим «Добавить» не трогаем, пока пользователь не кликнул по списку
        if *self.edit_mode.borrow() == EditMode::New && self.lv_meters.selected_item().is_none() {
            return;
        }
        match self.lv_meters.selected_item() {
            Some(row) => {
                let cfg = self.cfg.borrow();
                if let Some(m) = cfg.meter.get(row) {
                    let m = m.clone();
                    drop(cfg);
                    self.set_edit_mode(EditMode::Edit(m.serial.clone()));
                    self.fill_meter_fields(&m);
                    self.set_status(&format!("Счётчик {}: правьте поля и нажмите «Сохранить изменения»", m.serial));
                }
            }
            None => {
                self.set_edit_mode(EditMode::None);
                self.set_status("Выберите счётчик в списке или нажмите «Добавить»");
            }
        }
    }

    fn meter_add(&self) {
        // Снимаем выделение в списке — режим «новый счётчик»
        if let Some(row) = self.lv_meters.selected_item() {
            self.lv_meters.select_item(row, false);
        }
        self.set_edit_mode(EditMode::New);
        self.txt_serial.set_text("");
        self.txt_addr.set_text("");
        self.txt_pass.set_text("111111");
        self.txt_coef.set_text("1500");
        self.txt_point.set_text("");
        self.cmb_inn.set_selection(if self.cfg.borrow().organization.is_empty() { None } else { Some(0) });
        self.txt_serial.set_focus();
        self.set_status("Новый счётчик: заполните поля и нажмите «Сохранить изменения»");
    }

    fn meter_save(&self) {
        let mode = self.edit_mode.borrow().clone();
        if mode == EditMode::None {
            return;
        }
        let m = match self.meter_from_fields() {
            Some(m) => m,
            None => return,
        };
        {
            let mut cfg = self.cfg.borrow_mut();
            match &mode {
                EditMode::Edit(old_serial) => {
                    // смена серийного не должна создавать дубликат
                    if old_serial != &m.serial && cfg.meter.iter().any(|x| x.serial == m.serial) {
                        drop(cfg);
                        nwg::modal_error_message(&self.window, "Счётчик", &format!("Счётчик {} уже есть в списке.", m.serial));
                        return;
                    }
                    if let Some(pos) = cfg.meter.iter().position(|x| &x.serial == old_serial) {
                        cfg.meter[pos] = m.clone();
                    } else {
                        cfg.meter.push(m.clone());
                    }
                }
                EditMode::New => {
                    if cfg.meter.iter().any(|x| x.serial == m.serial) {
                        drop(cfg);
                        nwg::modal_error_message(&self.window, "Счётчик", &format!("Счётчик {} уже есть в списке. Выберите его в списке для правки.", m.serial));
                        return;
                    }
                    cfg.meter.push(m.clone());
                }
                EditMode::None => unreachable!(),
            }
        }
        if self.save_cfg() {
            *self.edit_mode.borrow_mut() = EditMode::Edit(m.serial.clone());
            self.refresh_meter_ui();
            self.set_status(&format!("Счётчик {} сохранён в базе", m.serial));
        }
    }

    fn meter_delete(&self) {
        let serial = match &*self.edit_mode.borrow() {
            EditMode::Edit(s) => s.clone(),
            _ => return,
        };
        let choice = nwg::modal_message(
            &self.window,
            &nwg::MessageParams {
                title: "Удаление счётчика",
                content: &format!("Удалить счётчик {} из настроек?\n(данные показаний в базе останутся)", serial),
                buttons: nwg::MessageButtons::YesNo,
                icons: nwg::MessageIcons::Question,
            },
        );
        if choice != nwg::MessageChoice::Yes {
            return;
        }
        self.cfg.borrow_mut().meter.retain(|m| m.serial != serial);
        if self.save_cfg() {
            *self.edit_mode.borrow_mut() = EditMode::None;
            self.refresh_meter_ui();
            self.set_status(&format!("Счётчик {} удалён из настроек", serial));
        }
    }

    fn org_edit(&self) {
        let cfg = self.cfg.borrow().clone();
        let current: Vec<String> = cfg
            .organization
            .iter()
            .map(|o| format!("{}|{}|{}", o.inn, o.name, o.point_code_prefix))
            .collect();
        let text = current.join("\r\n");
        let input = match input_dialog(
            &self.window,
            "Организации (ИНН)",
            "По одной организации на строку:\r\nИНН|Название|Префикс кода точки учёта\r\n(префикс из договоров МЭС, например 12345678)",
            &text,
        ) {
            Some(t) => t,
            None => return,
        };
        let mut orgs = Vec::new();
        for line in input.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('|').map(|p| p.trim()).collect();
            if parts.len() != 3 || parts[0].is_empty() || parts[1].is_empty() || parts[2].is_empty() {
                nwg::modal_error_message(&self.window, "Организации", &format!("Неверная строка: {}\nФормат: ИНН|Название|Префикс", line));
                return;
            }
            if !parts[0].chars().all(|c| c.is_ascii_digit()) || (parts[0].len() != 10 && parts[0].len() != 12) {
                nwg::modal_error_message(&self.window, "Организации", &format!("ИНН '{}' должен содержать 10 или 12 цифр", parts[0]));
                return;
            }
            orgs.push(Organization {
                inn: parts[0].to_string(),
                name: parts[1].to_string(),
                point_code_prefix: parts[2].to_string(),
            });
        }
        drop(cfg);
        self.cfg.borrow_mut().organization = orgs;
        if self.save_cfg() {
            self.refresh_meter_ui();
            self.set_status("Организации сохранены в базе");
        }
    }

    fn save_connection(&self) {
        let port = match self.cmb_port.selection_string() {
            Some(p) if !p.trim().is_empty() => p.trim().to_uppercase(),
            _ => {
                nwg::modal_error_message(
                    &self.window,
                    "Подключение",
                    "COM-порт не выбран.\nПодключите ИК-головку к USB и нажмите «Обновить» — порт появится в списке.",
                );
                return;
            }
        };
        let baud: u32 = self.cmb_baud.selection_string().unwrap_or_else(|| "9600".into()).parse().unwrap_or(9600);
        {
            let mut cfg = self.cfg.borrow_mut();
            cfg.connection.port = port;
            cfg.connection.baud = baud;
        }
        if self.save_cfg() {
            self.set_status("Параметры подключения сохранены в базе");
        }
    }

    fn relayout(&self) {
        let (w, h) = self.window.size();
        let w = w as i32;
        let h = h as i32;
        let tab_h = (h - 60).max(300);
        self.tabs.set_size((w - 16).max(100) as u32, tab_h as u32);
        self.tabs.set_position(8, 8);

        let inner_w = (w - 46).max(300) as u32;
        self.txt_result.set_size(inner_w, (tab_h - 200).max(100) as u32);
        self.lv_coverage.set_size(inner_w, (tab_h - 140).max(100) as u32);
        self.txt_data_log.set_position(16, tab_h - 100);
        self.txt_data_log.set_size(inner_w, 60);
        self.txt_poll_log.set_size(inner_w, (tab_h - 486).max(80) as u32);
        self.lv_meters.set_size((w - 470).max(300) as u32, 130);
        for (btn, y) in [(&self.btn_meter_add, 74), (&self.btn_meter_save, 110), (&self.btn_meter_del, 146), (&self.btn_org, 182)] {
            btn.set_position(w - 430, y);
        }
        self.btn_poll.set_position(w - 420, 282);
        self.btn_stop.set_position(w - 240, 282);
        self.poll_progress.set_position(w - 290, 386);
    }

    fn period_changed(&self) {
        let custom = self.cmb_period.selection() == Some(3);
        self.txt_from.set_enabled(custom);
        self.txt_to.set_enabled(custom);
    }

    /// Список COM-портов из реестра (активные порты драйверов).
    /// Порт появляется после подключения ИК-головки к USB и нажатия «Обновить».
    fn refresh_ports(&self) {
        let ports = crate::ports::available_com_ports();
        let saved = self.cfg.borrow().connection.port.clone();
        let current = self.cmb_port.selection_string().unwrap_or_else(|| saved.clone());
        self.cmb_port.set_collection(ports.clone());
        if let Some(idx) = ports.iter().position(|p| p.eq_ignore_ascii_case(current.trim())) {
            self.cmb_port.set_selection(Some(idx));
        } else if !ports.is_empty() {
            self.cmb_port.set_selection(Some(0));
        } else {
            self.cmb_port.set_selection(None);
            self.set_status("COM-порты не найдены: подключите ИК-головку к USB и нажмите «Обновить»");
        }
        // Сохранённый порт исчез из системы (головку вынули) — сбрасываем,
        // чтобы опрос не пытался открыть несуществующий порт.
        if !saved.is_empty() && !ports.iter().any(|p| p.eq_ignore_ascii_case(&saved)) {
            self.cfg.borrow_mut().connection.port = String::new();
            let _ = self.save_cfg();
            self.set_status(&format!(
                "COM-порты не найдены (сохранённый {} недоступен). Подключите ИК-головку и нажмите «Обновить»",
                saved
            ));
        }
    }

    fn poll_period(&self) -> Option<PollPeriod> {
        match self.cmb_period.selection() {
            Some(0) => Some(PollPeriod::PreviousMonth),
            Some(1) => Some(PollPeriod::CurrentMonth),
            Some(2) => Some(PollPeriod::AllTime),
            Some(3) => {
                let from = parse_date_input(&self.txt_from.text());
                let to = parse_date_input(&self.txt_to.text());
                match (from, to) {
                    (Some(f), Some(t)) if f <= t => Some(PollPeriod::Range(f, t)),
                    _ => {
                        nwg::modal_error_message(&self.window, "Период", "Укажите даты в формате ДД.ММ.ГГГГ (начало не позже конца).");
                        None
                    }
                }
            }
            _ => Some(PollPeriod::PreviousMonth),
        }
    }

    /// Серийный из выпадающего списка (индекс 0 = все).
    fn selected_meter(&self, cmb: &nwg::ComboBox<String>) -> Option<String> {
        match cmb.selection() {
            Some(0) | None => None,
            Some(i) => {
                let cfg = self.cfg.borrow();
                cfg.meter.get(i - 1).map(|m| m.serial.clone())
            }
        }
    }

    fn month_input(&self) -> Option<Month> {
        let text = self.txt_month.text();
        match Month::parse(text.trim()) {
            Ok(m) => Some(m),
            Err(e) => {
                nwg::modal_error_message(&self.window, "Месяц", &format!("{:#}\nПример: 2026.11", e));
                None
            }
        }
    }

    fn set_status(&self, text: &str) {
        self.status.set_text(0, text);
    }

    fn append(box_: &nwg::TextBox, text: &str) {
        let mut t = box_.text();
        t.push_str(text);
        t.push_str("\r\n");
        box_.set_text(&t);
        box_.scroll_lastline();
    }

    fn set_busy(&self, busy: bool) {
        *self.busy.borrow_mut() = busy;
        for btn in [
            &self.btn_xml_single, &self.btn_xml_combined, &self.btn_profiles, &self.btn_maximums,
            &self.btn_all, &self.btn_import, &self.btn_coverage,
            &self.btn_meter_add, &self.btn_org,
            &self.btn_save_conn, &self.btn_ports_refresh,
        ] {
            btn.set_enabled(!busy);
        }
        // Кнопки, зависящие от выбора, восстанавливаются по состоянию
        if !busy {
            let mode = self.edit_mode.borrow().clone();
            self.btn_meter_save.set_enabled(mode != EditMode::None);
            self.btn_meter_del.set_enabled(matches!(mode, EditMode::Edit(_)));
            self.poll_meter_changed();
        } else {
            self.btn_poll.set_enabled(false);
            self.btn_meter_save.set_enabled(false);
            self.btn_meter_del.set_enabled(false);
        }
        self.btn_stop.set_enabled(busy);
        self.cmb_period.set_enabled(!busy);
        self.cmb_poll_meter.set_enabled(!busy);
        if !busy {
            self.poll_progress.set_pos(0);
            self.lbl_progress.set_text("Готово");
            *self.cancel_flag.borrow_mut() = None;
        }
    }

    fn start_task(&self, title: &str, task: Task) {
        if *self.busy.borrow() {
            return;
        }
        let cfg = self.cfg.borrow().clone();
        let tx = self.tx.borrow().as_ref().unwrap().clone();
        let sender = self.notice.sender();
        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancel_flag.borrow_mut() = Some(cancel.clone());
        self.set_busy(true);
        self.set_status(title);
        let is_poll = matches!(task, Task::Poll(_, _));
        let auto_export = is_poll && self.chk_auto_export.check_state() == nwg::CheckBoxState::Checked;
        let export_month = self.txt_month.text();
        if is_poll {
            Self::append(&self.txt_poll_log, &format!("=== {} ===", title));
        } else {
            Self::append(&self.txt_result, &format!("=== {} ===", title));
        }

        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<String> {
                let mut log = |msg: &str| {
                    let _ = tx.send(TaskMsg::Log(msg.to_string()));
                    sender.notice();
                };
                match task {
                    Task::Poll(period, meter) => {
                        let mut progress = |percent: u32, stage: &str| {
                            let _ = tx.send(TaskMsg::Progress(percent, stage.to_string()));
                            sender.notice();
                        };
                        let mut pp = PollProgress {
                            log: &mut log,
                            progress: &mut progress,
                            cancel: cancel.clone(),
                        };
                        let summary = poll::poll_with_summary_line(&cfg, &period, meter.as_deref(), &mut pp)?;
                        if auto_export {
                            if let Ok(m) = Month::parse(export_month.trim()) {
                                match poll::export_month_all(&cfg, m, &mut log) {
                                    Ok(line) => return Ok(format!("{}\n{}", summary, line)),
                                    Err(e) => return Ok(format!("{}\nОтчёты не сформированы: {:#}", summary, e)),
                                }
                            }
                        }
                        Ok(summary)
                    }
                    Task::RefreshCoverage(m) => {
                        let conn = db::open(&cfg.database.path)?;
                        let cov = ops::coverage(&cfg, &conn, m)?;
                        let expected = 24 * 60 / cfg.export.interval_minutes;
                        let mut all_days = Vec::new();
                        let mut d = m.first_day();
                        while d <= m.last_day() {
                            all_days.push(d);
                            d = d.succ_opt().expect("date");
                        }
                        let mut rows: CoverageRows = Vec::new();
                        for (serial, days) in cov {
                            let cells: Vec<(String, String)> = all_days
                                .iter()
                                .map(|d| {
                                    let v = match days.get(d) {
                                        None => "—".to_string(),
                                        Some(n) if *n as u32 == expected => n.to_string(),
                                        Some(n) => format!("{} !", n),
                                    };
                                    (d.format("%d.%m.%Y").to_string(), v)
                                })
                                .collect();
                            rows.push((serial, cells));
                        }
                        let _ = tx.send(TaskMsg::Coverage(rows));
                        sender.notice();
                        Ok("Покрытие обновлено".into())
                    }
                    other => run_export_task(&cfg, other, &mut log),
                }
            }));
            let msg = match result {
                Ok(Ok(done)) => TaskMsg::Done(done),
                Ok(Err(e)) => TaskMsg::Failed(format!("{:#}", e)),
                Err(_) => TaskMsg::Failed("Внутренняя ошибка операции (подробности в журнале). Сообщите разработчику.".into()),
            };
            let _ = tx.send(msg);
            sender.notice();
        });
    }

    fn on_task_msg(&self) {
        // Вычерпываем сообщения в локальный список коротким заимствованием:
        // ниже показываются модальные окна, которые прокачивают очередь
        // сообщений и могут повторно вызвать OnNotice (реентерабельность).
        let msgs: Vec<TaskMsg> = {
            let mut rx_ref = self.rx.borrow_mut();
            let rx = match rx_ref.as_mut() {
                Some(r) => r,
                None => return,
            };
            let mut v = Vec::new();
            while let Ok(m) = rx.try_recv() {
                v.push(m);
            }
            v
        };
        for msg in msgs {
            match msg {
                TaskMsg::Log(line) => {
                    Self::append(&self.txt_poll_log, &line);
                    Self::append(&self.txt_result, &line);
                    Self::append(&self.txt_data_log, &line);
                }
                TaskMsg::Progress(percent, stage) => {
                    self.poll_progress.set_pos(percent.min(100));
                    self.lbl_progress.set_text(&format!("{}% — {}", percent.min(100), stage));
                    self.set_status(&format!("Опрос: {}% — {}", percent.min(100), stage));
                }
                TaskMsg::Done(summary) => {
                    Self::append(&self.txt_poll_log, &summary);
                    Self::append(&self.txt_result, &summary);
                    self.poll_progress.set_pos(0);
                    self.lbl_progress.set_text("Готово");
                    self.set_status(&summary);
                    self.set_busy(false);
                    if summary.starts_with("Опрос завершён") {
                        self.after_poll_success();
                        self.do_refresh_coverage();
                    }
                }
                TaskMsg::Failed(err) => {
                    Self::append(&self.txt_poll_log, &format!("ОШИБКА: {}", err));
                    Self::append(&self.txt_result, &format!("ОШИБКА: {}", err));
                    self.set_status("Ошибка — подробности в журнале");
                    self.set_busy(false);
                    nwg::modal_error_message(&self.window, "Ошибка", &err);
                }
                TaskMsg::Coverage(rows) => {
                    self.fill_coverage(rows);
                    if *self.busy.borrow() {
                        self.set_busy(false);
                    }
                    self.set_status("Покрытие обновлено");
                }
            }
        }
    }

    fn fill_coverage(&self, rows: CoverageRows) {
        self.lv_coverage.clear();
        while self.lv_coverage.column_len() > 1 {
            self.lv_coverage.remove_column(1);
        }
        for (i, (serial, _)) in rows.iter().enumerate() {
            self.lv_coverage.insert_column(nwg::InsertListViewColumn {
                index: Some(i as i32 + 1),
                fmt: Some(nwg::ListViewColumnFlags::RIGHT),
                width: Some(130),
                text: Some(serial.clone()),
            });
        }
        if rows.is_empty() {
            return;
        }
        let mut all_days: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (_, days) in &rows {
            for (d, _) in days {
                all_days.insert(d.clone());
            }
        }
        for day in all_days {
            let mut cells = vec![day.clone()];
            for (_, days) in &rows {
                let v = days
                    .iter()
                    .find(|(d, _)| *d == day)
                    .map(|(_, n)| n.clone())
                    .unwrap_or_else(|| "—".into());
                cells.push(v);
            }
            self.lv_coverage.insert_items_row(None, &cells);
        }
    }

    // ---- Кнопки ----

    fn do_poll(&self) {
        if self.cfg.borrow().meter.is_empty() {
            nwg::modal_error_message(
                &self.window,
                "Опрос",
                "Сначала добавьте хотя бы один счётчик:\nкнопка «Добавить» → заполните поля → «Сохранить изменения».\nИНН организации задаётся кнопкой «Организации (ИНН)…».",
            );
            return;
        }
        // Требуется реально выбранный доступный COM-порт
        let port = match self.cmb_port.selection_string() {
            Some(p) if !p.trim().is_empty() => p,
            _ => {
                nwg::modal_error_message(
                    &self.window,
                    "Опрос",
                    "COM-порт не выбран — опрос невозможен.\n\nПодключите ИК-головку к USB, нажмите «Обновить»,\nвыберите появившийся порт и нажмите «Сохранить подключение».",
                );
                return;
            }
        };
        let saved_port = self.cfg.borrow().connection.port.clone();
        if !port.eq_ignore_ascii_case(&saved_port) {
            nwg::modal_error_message(
                &self.window,
                "Опрос",
                &format!(
                    "Выбранный порт {} не сохранён в настройках (сохранён {}).\nНажмите «Сохранить подключение».",
                    port, saved_port
                ),
            );
            return;
        }
        let period = match self.poll_period() {
            Some(p) => p,
            None => return,
        };
        let meter = self.selected_meter(&self.cmb_poll_meter);
        *self.last_poll_meter.borrow_mut() = meter.clone();
        let today = chrono::Local::now().date_naive();
        let (from, to) = period.resolve(today);
        let target = meter.clone().unwrap_or_else(|| "все счётчики".into());
        let title = format!("Опрос [{}]: {} — {}", target, from.format("%d.%m.%Y"), to.format("%d.%m.%Y"));
        self.start_task(&title, Task::Poll(period, meter));
    }

    fn do_stop(&self) {
        if let Some(flag) = self.cancel_flag.borrow().as_ref() {
            flag.store(true, Ordering::Relaxed);
            self.set_status("Остановка после текущей операции…");
        }
    }

    /// После успешного опроса одного счётчика — подсказка и автопереход
    /// к следующему в списке (физически подключаемся по очереди).
    fn after_poll_success(&self) {
        let polled = self.last_poll_meter.borrow_mut().take();
        let serial = match polled {
            Some(s) => s,
            None => return, // опрашивали «Все счётчики»
        };
        let cfg = self.cfg.borrow();
        let idx = match cfg.meter.iter().position(|m| m.serial == serial) {
            Some(i) => i,
            None => return,
        };
        match cfg.meter.get(idx + 1) {
            Some(next) => {
                let next_serial = next.serial.clone();
                let next_name = next.point_name.clone();
                drop(cfg);
                self.cmb_poll_meter.set_selection(Some(idx + 2));
                nwg::modal_info_message(
                    &self.window,
                    "Счётчик опрошен",
                    &format!(
                        "Счётчик {} опрошен, данные сохранены в базе.\n\nОтключите ИК-головку и подключите её к следующему счётчику:\n{} — {}\n\nОн уже выбран в списке «Опрашивать» — нажмите «Начать опрос».",
                        serial, next_serial, next_name
                    ),
                );
            }
            None => {
                drop(cfg);
                nwg::modal_info_message(
                    &self.window,
                    "Счётчик опрошен",
                    &format!(
                        "Счётчик {} опрошен, данные сохранены в базе.\nЭто последний счётчик в списке.\n\nОтчёты можно сформировать на вкладке «Отчёты».",
                        serial
                    ),
                );
            }
        }
    }

    /// Общая проверка перед любым экспортом: настроенные счётчики и
    /// наличие данных за месяц в базе (иначе — подсказка, без запуска задачи).
    fn ensure_export_ready(&self, m: Month) -> bool {
        if self.cfg.borrow().meter.is_empty() {
            nwg::modal_error_message(
                &self.window,
                "Отчёты",
                "Нет настроенных счётчиков.\nВкладка «Опрос счётчиков» → «Добавить» → «Сохранить изменения».",
            );
            return false;
        }
        let has_data = (|| -> Result<bool> {
            let cfg = self.cfg.borrow();
            let conn = db::open(&cfg.database.path)?;
            for meter in &cfg.meter {
                if !db::month_records(&conn, &meter.serial, &m)?.is_empty() {
                    return Ok(true);
                }
            }
            Ok(false)
        })();
        match has_data {
            Ok(true) => true,
            Ok(false) => {
                nwg::modal_error_message(
                    &self.window,
                    "Отчёты",
                    &format!(
                        "В базе нет данных за {}.\nСначала выполните опрос: вкладка «Опрос счётчиков» → «Начать опрос».",
                        m.dir_name()
                    ),
                );
                false
            }
            Err(e) => {
                nwg::modal_error_message(&self.window, "Отчёты", &format!("Не удалось прочитать базу:\n{:#}", e));
                false
            }
        }
    }

    fn do_export_xml_single(&self) {
        let meter = self.selected_meter(&self.cmb_report_meter);
        if meter.is_none() {
            nwg::modal_error_message(&self.window, "XML по счётчику", "Выберите конкретный счётчик в списке «Счётчик» (не «Все счётчики»).");
            return;
        }
        if let Some(m) = self.month_input() {
            if !self.ensure_export_ready(m) {
                return;
            }
            self.start_task(
                &format!("XML по счётчику {} за {}", meter.clone().unwrap_or_default(), m.dir_name()),
                Task::ExportXml(m, XmlMode::PerMeter, meter),
            );
        }
    }

    fn do_export_xml_combined(&self) {
        if let Some(m) = self.month_input() {
            if !self.ensure_export_ready(m) {
                return;
            }
            self.start_task(
                &format!("Объединённый XML по ИНН за {}", m.dir_name()),
                Task::ExportXml(m, XmlMode::Combined, None),
            );
        }
    }

    fn do_export_profiles(&self) {
        if let Some(m) = self.month_input() {
            if !self.ensure_export_ready(m) {
                return;
            }
            let meter = self.selected_meter(&self.cmb_report_meter);
            self.start_task(&format!("Профили за {}", m.dir_name()), Task::ExportProfiles(m, meter));
        }
    }

    fn do_export_maximums(&self) {
        if let Some(m) = self.month_input() {
            if !self.ensure_export_ready(m) {
                return;
            }
            let partial = self.chk_partial.check_state() == nwg::CheckBoxState::Checked;
            let meter = self.selected_meter(&self.cmb_report_meter);
            self.start_task(&format!("Максимумы за {}", m.dir_name()), Task::ExportMaximums(m, partial, meter));
        }
    }

    fn do_export_all(&self) {
        if let Some(m) = self.month_input() {
            if !self.ensure_export_ready(m) {
                return;
            }
            let partial = self.chk_partial.check_state() == nwg::CheckBoxState::Checked;
            self.start_task(&format!("Все отчёты за {}", m.dir_name()), Task::ExportAll(m, partial));
        }
    }

    fn do_import_html(&self) {
        let dlg = self.folder_dialog.borrow();
        if !dlg.run(Some(&self.window)) {
            return;
        }
        if let Ok(dir) = dlg.get_selected_item() {
            let path = PathBuf::from(dir);
            drop(dlg);
            self.start_task(&format!("Импорт HTML: {}", path.display()), Task::ImportHtml(path));
        }
    }

    fn do_refresh_coverage(&self) {
        let text = self.txt_month.text();
        if let Ok(m) = Month::parse(text.trim()) {
            self.start_task(&format!("Покрытие {}", m.dir_name()), Task::RefreshCoverage(m));
        }
    }

    fn open_report_folder(&self) {
        let m = match self.month_input() {
            Some(m) => m,
            None => return,
        };
        let cfg = self.cfg.borrow();
        let paths = ops::MonthPaths::new(&cfg, m);
        let _ = paths.ensure();
        open_explorer(&paths.root);
    }

    fn open_db_folder(&self) {
        let base = self.base_dir.borrow().clone();
        open_explorer(&base);
    }

    fn exit(&self) {
        if let Some(flag) = self.cancel_flag.borrow().as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
        nwg::stop_thread_dispatch();
    }
}

fn parse_date_input(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    NaiveDate::parse_from_str(s, "%d.%m.%Y")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

fn run_export_task(cfg: &Config, task: Task, log: &mut dyn FnMut(&str)) -> Result<String> {
    let conn = db::open(&cfg.database.path)?;
    match task {
        Task::ImportHtml(dir) => {
            let n = ops::import_html_dir(cfg, &conn, &dir, log)?;
            Ok(format!("Импорт завершён: {} записей", n))
        }
        Task::ExportXml(m, mode, meter) => {
            let s = ops::export_xml_month_mode(cfg, &conn, m, None, meter.as_deref(), mode, log)?;
            if s.created == 0 {
                anyhow::bail!(
                    "Не создано ни одного XML за {} (пропущено дней: {}). Проверьте полноту данных на вкладке «Данные».",
                    m.dir_name(),
                    s.skipped
                );
            }
            Ok(format!("XML: создано {}, пропущено дней {}", s.created, s.skipped))
        }
        Task::ExportProfiles(m, meter) => {
            let n = ops::export_profiles_month(cfg, &conn, m, meter.as_deref(), log)?;
            Ok(format!("Профили: счётчиков обработано {}", n))
        }
        Task::ExportMaximums(m, partial, meter) => {
            let n = ops::export_maximums_month(cfg, &conn, m, meter.as_deref(), partial, log)?;
            Ok(format!("Максимумы: счётчиков обработано {}", n))
        }
        Task::ExportAll(m, partial) => {
            let s = ops::export_xml_month(cfg, &conn, m, None, log)?;
            let p = ops::export_profiles_month(cfg, &conn, m, None, log)?;
            let x = ops::export_maximums_month(cfg, &conn, m, None, partial, log)?;
            Ok(format!(
                "Готово: XML {} (пропущено {}), профили {}, максимумы {}",
                s.created, s.skipped, p, x
            ))
        }
        Task::Poll(_, _) | Task::RefreshCoverage(_) => unreachable!(),
    }
}

fn open_explorer(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Простое модальное окно с многострочным полем ввода (для организаций).
fn input_dialog(parent: &nwg::Window, title: &str, hint: &str, initial: &str) -> Option<String> {
    use std::cell::Cell;

    let mut dialog = nwg::Window::default();
    let mut label = nwg::Label::default();
    let mut text = nwg::TextBox::default();
    let mut ok = nwg::Button::default();
    let mut cancel = nwg::Button::default();

    nwg::Window::builder()
        .size((560, 360))
        .title(title)
        .flags(nwg::WindowFlags::WINDOW | nwg::WindowFlags::VISIBLE)
        .parent(Some(parent))
        .build(&mut dialog)
        .ok()?;
    nwg::Label::builder()
        .text(hint)
        .parent(&dialog)
        .position((12, 10))
        .size((520, 60))
        .build(&mut label)
        .ok()?;
    nwg::TextBox::builder()
        .text(initial)
        .parent(&dialog)
        .position((12, 76))
        .size((520, 200))
        .flags(nwg::TextBoxFlags::VISIBLE | nwg::TextBoxFlags::VSCROLL | nwg::TextBoxFlags::AUTOVSCROLL)
        .build(&mut text)
        .ok()?;
    nwg::Button::builder()
        .text("Сохранить")
        .parent(&dialog)
        .position((340, 286))
        .size((90, 30))
        .build(&mut ok)
        .ok()?;
    nwg::Button::builder()
        .text("Отмена")
        .parent(&dialog)
        .position((440, 286))
        .size((90, 30))
        .build(&mut cancel)
        .ok()?;

    let result: std::rc::Rc<Cell<Option<String>>> = std::rc::Rc::new(Cell::new(None));
    let text_rc = std::rc::Rc::new(text);
    let text_ref = text_rc.clone();
    let result_ref = result.clone();
    let ok_handle = ok.handle;
    let handler = nwg::full_bind_event_handler(&dialog.handle, move |evt, _data, handle| match evt {
        nwg::Event::OnButtonClick => {
            if handle == ok_handle {
                result_ref.set(Some(text_ref.text()));
            }
            nwg::stop_thread_dispatch();
        }
        nwg::Event::OnWindowClose => {
            nwg::stop_thread_dispatch();
        }
        _ => {}
    });
    parent.set_enabled(false);
    nwg::dispatch_thread_events();
    parent.set_enabled(true);
    nwg::unbind_event_handler(&handler);
    result.take()
}

pub fn run(base_dir: &Path) -> Result<()> {
    nwg::init().map_err(|e| anyhow::anyhow!("Ошибка инициализации GUI: {:?}", e))?;
    nwg::Font::set_global_family("Segoe UI")
        .map_err(|e| anyhow::anyhow!("Ошибка шрифта: {:?}", e))?;

    let app = App {
        base_dir: RefCell::new(base_dir.to_path_buf()),
        cfg: RefCell::new(Config::default_for_base(base_dir)),
        ..Default::default()
    };
    let _ui = App::build_ui(app).map_err(|e| anyhow::anyhow!("Ошибка построения GUI: {:?}", e))?;
    nwg::dispatch_thread_events();
    Ok(())
}