//! 新增 job 精靈（phase 2 §4.1）：選模板 → 基本資料 → 排程 → 確認並建立檔案 → repository → 離線保存。
//! 精靈不保存進度。第 4 步寫出檔案之後 job 已經存在，離開精靈後由 job 頁接著做（§4.2）；
//! repository 與離線保存都經 [`OpsState`] 執行，離開精靈也不會中斷或丟掉結果。

use std::path::{Path, PathBuf};

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use kurabak_core::history::TaskKind;
use kurabak_core::job::{Every, Schedule, TimeOfDay};
use kurabak_core::os::Os;
use kurabak_core::paths::Layout;
use kurabak_core::profile::example_local_repo;
use kurabak_core::template::{TEMPLATES, Template};
use kurabak_core::verbs::new::{
    Created, create_job, default_maintain, default_repo_path, suggest_backup_time,
};
use kurabak_core::verbs::rclone_remotes;

use crate::applog;
use crate::model::helper_form::{AdvField, AdvancedForm};
use crate::model::job::recent_when;
use crate::model::overview::schedule_text;
use crate::model::wizard::{
    Basics, Field, RepoChoice, Step, new_job, source_list, validate_basics,
};
use crate::ui::checks::ChecksView;
use crate::ui::error_panel::{ErrorPanel, sync_panel};
use crate::ui::ops::{OpKind, OpsEvent, OpsState};
use crate::ui::schedule_editor::{ScheduleChanged, ScheduleEditor};
use crate::ui::scheduler::{self, SlotView, slot_text};
use crate::ui::{Back, NavEvent, Screen};

const LABEL_W: f32 = 7.5;

/// 「進階」區的欄位、標籤與說明；順序同 `WizardView::advanced` 的輸入框。
const ADV_FIELDS: [(AdvField, &str, &str); 5] = [
    (
        AdvField::ChunkSize,
        "chunk-size",
        "切塊大小，影響去重效果與索引大小",
    ),
    (
        AdvField::PackSize,
        "pack-size",
        "pack 檔的目標大小，影響上傳檔案數",
    ),
    (
        AdvField::PackGrowfactor,
        "pack-growfactor",
        "pack 大小隨 repo 成長的倍數",
    ),
    (
        AdvField::Compression,
        "compression",
        "zstd 壓縮等級（-7–22，0 為不壓縮）",
    ),
    (
        AdvField::MaxUnused,
        "max-unused",
        "例如 20%、100GiB 或 unlimited",
    ),
];

/// 來源路徑輸入欄的範例。
#[cfg(windows)]
fn source_placeholder() -> String {
    r"例如 D:\ 或 D:\Photos".into()
}

/// 來源路徑輸入欄的範例。
#[cfg(unix)]
fn source_placeholder() -> String {
    let home = std::env::home_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "/Users/<使用者>".into());
    format!("例如 {home}/Documents 或 /Volumes/Photos")
}

fn adv_text(f: &AdvancedForm, k: AdvField) -> &str {
    match k {
        AdvField::ChunkSize => &f.chunk_size,
        AdvField::PackSize => &f.pack_size,
        AdvField::PackGrowfactor => &f.pack_growfactor,
        AdvField::Compression => &f.compression,
        AdvField::MaxUnused => &f.max_unused,
    }
}

fn template_advanced(t: &Template) -> AdvancedForm {
    let (params, max_unused) = t.helper_defaults();
    AdvancedForm::from_defaults(&params, &max_unused)
}

impl EventEmitter<NavEvent> for WizardView {}

/// 背景讀到的現有 job 名稱與建議的備份時間。
struct Loaded {
    existing: Vec<String>,
    skipped: Vec<(TimeOfDay, String)>,
}

struct SourceRow {
    id: usize,
    input: Entity<InputState>,
    /// 最近一次檢查的值與它是否存在
    checked: Option<(String, bool)>,
    _sub: Subscription,
}

pub struct WizardView {
    layout: Option<Layout>,
    ops: Entity<OpsState>,
    step: Step,
    /// [`TEMPLATES`] 的索引
    template: usize,
    /// None：讀取中
    loaded: Option<Loaded>,
    name: Entity<InputState>,
    sources: Vec<SourceRow>,
    next_source_id: usize,
    remote: Entity<SelectState<Vec<String>>>,
    remote_value: String,
    /// `rclone listremotes` 的結果；None：還沒查或查詢中
    remotes: Option<Result<Vec<String>, String>>,
    remotes_loading: bool,
    repo_path: Entity<InputState>,
    /// 使用者改過 repo 路徑：之後不再跟著名稱與模板換預設值
    repo_path_edited: bool,
    repo: RepoChoice,
    /// 在這一步按過「下一步」：所有欄位的錯誤都顯示
    tried_basics: bool,
    backup: Entity<ScheduleEditor>,
    maintain: Entity<ScheduleEditor>,
    /// 到過排程這一步：之後讀到的建議時間不再覆蓋備份時間
    schedule_visited: bool,
    /// 「進階」區的輸入框，順序同 [`ADV_FIELDS`]
    advanced: [Entity<InputState>; 5],
    advanced_open: bool,
    /// 目前模板的進階預設；換模板時交給 `AdvancedForm::retemplate` 當舊值
    advanced_defaults: AdvancedForm,
    creating: bool,
    /// 第 4 步寫出的檔案；從此 job 名稱固定為 `job`
    created: Option<Created>,
    job: String,
    create_error: Option<String>,
    create_error_view: Option<(String, Entity<ErrorPanel>)>,
    checks: Option<(Entity<ChecksView>, Subscription)>,
    repo_done: bool,
    repo_error: Option<String>,
    repo_error_view: Option<(String, Entity<ErrorPanel>)>,
    /// 這個精靈開著時建立成功的備份包
    exported: Option<PathBuf>,
    /// 離線保存完成或按了「稍後再做」
    offline_done: bool,
    notice: Option<SharedString>,
    _subs: Vec<Subscription>,
}

fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
}

impl WizardView {
    pub fn new(
        layout: Option<Layout>,
        ops: Entity<OpsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let template = TEMPLATES
            .iter()
            .position(|t| t.name == "local")
            .unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("例如 d-drive"));
        let repo_path = cx.new(|cx| {
            InputState::new(window, cx).default_value(default_repo_path(&TEMPLATES[template], ""))
        });
        let remote = cx.new(|cx| SelectState::new(Vec::<String>::new(), None, window, cx));
        let daily = Schedule {
            every: Every::Days(1),
            at: TimeOfDay { hour: 2, minute: 0 },
        };
        let backup = cx.new(|cx| ScheduleEditor::new("b", &daily, window, cx));
        let maintain = cx.new(|cx| ScheduleEditor::new("m", &default_maintain(), window, cx));
        let advanced_defaults = template_advanced(&TEMPLATES[template]);
        let advanced = ADV_FIELDS.map(|(k, _, _)| {
            let value = adv_text(&advanced_defaults, k).to_string();
            cx.new(|cx| {
                let s = InputState::new(window, cx).default_value(value);
                if k == AdvField::MaxUnused {
                    s
                } else {
                    s.placeholder("rustic 預設")
                }
            })
        });
        let mut subs = vec![
            cx.subscribe_in(&name, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.sync_repo_default(window, cx);
                }
            }),
            cx.subscribe(&repo_path, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.repo_path_edited = true;
                    cx.notify();
                }
            }),
            cx.subscribe(&remote, |this, _, ev: &SelectEvent<Vec<String>>, cx| {
                let SelectEvent::Confirm(v) = ev;
                this.remote_value = v.clone().unwrap_or_default();
                cx.notify();
            }),
            cx.observe(&ops, |_, _, cx| cx.notify()),
            cx.subscribe(&ops, Self::on_ops_event),
        ];
        for s in [&backup, &maintain] {
            subs.push(cx.subscribe(s, |_, _, _: &ScheduleChanged, cx| cx.notify()));
        }
        for s in &advanced {
            subs.push(cx.subscribe(s, |_, _, _: &InputEvent, cx| cx.notify()));
        }
        subs.extend(scheduler::observe(cx));
        let mut this = Self {
            layout,
            ops,
            step: Step::Template,
            template,
            loaded: None,
            name,
            sources: vec![],
            next_source_id: 0,
            remote,
            remote_value: String::new(),
            remotes: None,
            remotes_loading: false,
            repo_path,
            repo_path_edited: false,
            repo: RepoChoice::New,
            tried_basics: false,
            backup,
            maintain,
            schedule_visited: false,
            advanced,
            advanced_open: false,
            advanced_defaults,
            creating: false,
            created: None,
            job: String::new(),
            create_error: None,
            create_error_view: None,
            checks: None,
            repo_done: false,
            repo_error: None,
            repo_error_view: None,
            exported: None,
            offline_done: false,
            notice: None,
            _subs: subs,
        };
        this.add_source(window, cx);
        this.load(window, cx);
        this
    }

    fn template(&self) -> &'static Template {
        &TEMPLATES[self.template]
    }

    fn set_notice(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(msg.into());
        cx.notify();
    }

    /// 讀現有 job 名稱與建議的備份時間（撞到既有 job 的時間就往後錯開，見 `suggest_backup_time`）。
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            self.loaded = Some(Loaded {
                existing: vec![],
                skipped: vec![],
            });
            return self.set_notice("找不到資料目錄，無法建立任務", cx);
        };
        cx.spawn_in(window, async move |this, cx| {
            let (names, (suggested, skipped)) = cx
                .background_spawn(async move { (layout.job_names(), suggest_backup_time(&layout)) })
                .await;
            let names = names.map_err(|e| format!("讀取現有任務失敗：{e:#}"));
            if let Err(e) = &names {
                applog::line(&format!("新增 job：{e}"));
            }
            this.update_in(cx, |this, window, cx| {
                let existing = match names {
                    Ok(n) => n,
                    Err(e) => {
                        this.set_notice(e, cx);
                        vec![]
                    }
                };
                if !this.schedule_visited {
                    this.backup.update(cx, |e, cx| {
                        if let Ok(s) = e.form(cx).to_schedule() {
                            e.set(&Schedule { at: suggested, ..s }, window, cx);
                        }
                    });
                }
                this.loaded = Some(Loaded { existing, skipped });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 名稱或模板改變時，沒改過的 repo 路徑跟著換成預設值。
    fn sync_repo_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.repo_path_edited {
            let name = self.name.read(cx).value().to_string();
            let path = default_repo_path(self.template(), &name);
            self.repo_path
                .update(cx, |s, cx| s.set_value(path, window, cx));
        }
        cx.notify();
    }

    fn load_remotes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.remotes_loading {
            return;
        }
        self.remotes_loading = true;
        self.remotes = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move { rclone_remotes(None) })
                .await
                .map_err(|e| format!("{e:#}"));
            if let Err(e) = &res {
                applog::line(&format!("新增 job：查詢 rclone remote 失敗：{e}"));
            }
            this.update_in(cx, |this, window, cx| {
                this.remotes_loading = false;
                if let Ok(list) = &res {
                    let keep = list.contains(&this.remote_value);
                    if !keep {
                        this.remote_value = list.first().cloned().unwrap_or_default();
                    }
                    let (list, value) = (list.clone(), this.remote_value.clone());
                    this.remote.update(cx, |s, cx| {
                        s.set_items(list, window, cx);
                        s.set_selected_value(&value, window, cx);
                    });
                }
                this.remotes = Some(res);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_source_id;
        self.next_source_id += 1;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(source_placeholder()));
        let sub = cx.subscribe(&input, move |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.check_source(id, cx);
            }
        });
        self.sources.push(SourceRow {
            id,
            input,
            checked: None,
            _sub: sub,
        });
        cx.notify();
    }

    /// 在背景確認來源存在；結果回來時該列的值已改就丟掉。
    fn check_source(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(row) = self.sources.iter().find(|r| r.id == id) else {
            return;
        };
        let value = row.input.read(cx).value().trim().to_string();
        cx.notify();
        if value.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let exists = cx
                .background_spawn({
                    let value = value.clone();
                    async move { Path::new(&value).exists() }
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(row) = this.sources.iter_mut().find(|r| r.id == id) {
                    row.checked = Some((value, exists));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn pick_source(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("選擇要備份的資料夾".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = picked.await;
            this.update_in(cx, |this, window, cx| match res {
                Ok(Ok(Some(dirs))) => {
                    let Some(dir) = dirs.into_iter().next() else {
                        return;
                    };
                    if let Some(row) = this.sources.iter().find(|r| r.id == id) {
                        let v = dir.display().to_string();
                        row.input.update(cx, |s, cx| s.set_value(v, window, cx));
                        this.check_source(id, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => {
                    let msg = format!("無法開啟資料夾選擇視窗：{e:#}");
                    applog::line(&msg);
                    this.set_notice(msg, cx);
                }
                Err(_) => this.set_notice("資料夾選擇視窗沒有回應", cx),
            })
            .ok();
        })
        .detach();
    }

    fn basics(&self, cx: &App) -> Basics {
        Basics {
            name: self.name.read(cx).value().to_string(),
            sources: self
                .sources
                .iter()
                .map(|r| r.input.read(cx).value().to_string())
                .collect(),
            remote: self.remote_value.clone(),
            repo_path: self.repo_path.read(cx).value().to_string(),
            repo: self.repo,
        }
    }

    fn basics_errors(&self, cx: &App) -> Vec<(Field, String)> {
        let t = self.template();
        let existing = self
            .loaded
            .as_ref()
            .map(|l| l.existing.as_slice())
            .unwrap_or_default();
        validate_basics(
            &self.basics(cx),
            t.needs_remote(),
            !t.needs_remote(),
            existing,
        )
    }

    fn schedules(&self, cx: &App) -> (Result<Schedule, String>, Result<Schedule, String>) {
        let form = |e: &Entity<ScheduleEditor>| e.read(cx).form(cx).to_schedule();
        (form(&self.backup), form(&self.maintain))
    }

    fn advanced_form(&self, cx: &App) -> AdvancedForm {
        let v = |i: usize| self.advanced[i].read(cx).value().to_string();
        AdvancedForm {
            chunk_size: v(0),
            pack_size: v(1),
            pack_growfactor: v(2),
            compression: v(3),
            max_unused: v(4),
        }
    }

    /// 換模板：使用者沒改過的進階欄位換成新模板的值。
    fn set_template(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.template = ix;
        self.remotes = None;
        let new = template_advanced(self.template());
        let mut form = self.advanced_form(cx);
        form.retemplate(&self.advanced_defaults, &new);
        for (input, (k, _, _)) in self.advanced.iter().zip(ADV_FIELDS) {
            let v = adv_text(&form, k).to_string();
            input.update(cx, |s, cx| s.set_value(v, window, cx));
        }
        self.advanced_defaults = new;
        self.sync_repo_default(window, cx);
    }

    fn go_step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        if step == Step::Basics && self.template().needs_remote() && self.remotes.is_none() {
            self.load_remotes(window, cx);
        }
        if step == Step::Schedule {
            self.schedule_visited = true;
        }
        self.step = step;
        cx.notify();
    }

    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step {
            Step::Basics => {
                self.tried_basics = true;
                if self.loaded.is_none() {
                    return self.set_notice("正在讀取現有的任務，請稍候再試", cx);
                }
                if !self.basics_errors(cx).is_empty() {
                    return cx.notify();
                }
            }
            Step::Schedule => {
                let (b, m) = self.schedules(cx);
                let adv_ok = self.advanced_form(cx).to_params().is_ok();
                if !adv_ok {
                    self.advanced_open = true;
                }
                if b.is_err() || m.is_err() || !adv_ok {
                    return cx.notify();
                }
            }
            Step::Confirm if self.created.is_none() => return,
            Step::Repository if !self.repo_done => return,
            _ => {}
        }
        if let Some(step) = self.step.next() {
            self.go_step(step, window, cx);
        }
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        match self.step.back(self.created.is_some()) {
            Some(step) => self.go_step(step, window, cx),
            None => cx.emit(NavEvent::Go(Screen::Overview)),
        }
    }

    /// 第 4 步「建立」：在背景寫出 profile 與 kurabak.toml。結果先寫進 gui.log 再更新畫面，
    /// 精靈在這期間被關掉時結果仍留在 log，job 也照樣出現在總覽。
    fn create(&mut self, cx: &mut Context<Self>) {
        if self.creating || self.created.is_some() {
            return;
        }
        let Some(layout) = self.layout.clone() else {
            return self.set_notice("找不到資料目錄，無法建立任務", cx);
        };
        let (Ok(backup), Ok(maintain)) = self.schedules(cx) else {
            return self.set_notice("排程有誤，請返回上一步修改", cx);
        };
        let Ok((params, max_unused)) = self.advanced_form(cx).to_params() else {
            return self.set_notice("進階參數有誤，請返回上一步修改", cx);
        };
        let job = new_job(
            self.template(),
            &self.basics(cx),
            backup,
            maintain,
            params,
            max_unused,
        );
        let name = job.name.clone();
        self.creating = true;
        self.create_error = None;
        self.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move { create_job(&layout, &job) })
                .await
                .map_err(|e| format!("{e:#}"));
            match &res {
                Ok(c) => applog::line(&format!(
                    "{name}：新增 job 精靈已寫出 {} 與 {}",
                    c.profile.display(),
                    c.helper.display()
                )),
                Err(e) => {
                    applog::line(&format!("{name}：新增 job 失敗：{}", e.replace('\n', "：")))
                }
            }
            this.update(cx, |this, cx| {
                this.creating = false;
                match res {
                    Ok(created) => {
                        this.created = Some(created);
                        this.job = name;
                        this.run_checks(cx);
                    }
                    Err(e) => this.create_error = Some(format!("建立任務失敗\n{e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run_checks(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        match &self.checks {
            Some((view, _)) => view.update(cx, |v, cx| {
                if !v.running() {
                    v.rerun(cx);
                }
            }),
            None => {
                let view = cx.new(|cx| ChecksView::new(layout, self.job.clone(), cx));
                let sub = cx.observe(&view, |_, _, cx| cx.notify());
                self.checks = Some((view, sub));
            }
        }
        cx.notify();
    }

    fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(e) = super::open_path(&path) {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_notice(msg, cx);
        }
    }

    /// 交給 `start` 向 [`OpsState`] 登記並啟動。回傳是否已啟動；沒有時原因顯示在提示列。
    fn start_with(
        &mut self,
        kind: OpKind,
        cx: &mut Context<Self>,
        start: impl FnOnce(&mut OpsState, String, &mut Context<OpsState>) -> Result<(), String>,
    ) -> bool {
        let job = self.job.clone();
        match self.ops.update(cx, |ops, cx| start(ops, job.clone(), cx)) {
            Ok(()) => {
                self.notice = None;
                cx.notify();
                true
            }
            Err(e) => {
                self.set_notice(format!("{job}：{}未啟動：{e}", kind.label()), cx);
                false
            }
        }
    }

    fn start_init(&mut self, cx: &mut Context<Self>) {
        self.repo_error = None;
        self.start_with(OpKind::Init, cx, |ops, job, cx| {
            ops.start(job, OpKind::Init, true, cx)
        });
    }

    /// 選原本的密碼檔，交給 [`OpsState::start_adopt`]。
    fn adopt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("選擇原有的 repo 密碼檔".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let src = match picked.await {
                Ok(Ok(Some(files))) => files.into_iter().next(),
                Ok(Err(e)) => {
                    let msg = format!("無法開啟檔案選擇視窗：{e:#}");
                    applog::line(&msg);
                    this.update(cx, |this, cx| this.set_notice(msg, cx)).ok();
                    None
                }
                _ => None,
            };
            let Some(src) = src else {
                return;
            };
            this.update(cx, |this, cx| {
                this.repo_error = None;
                this.start_with(OpKind::Adopt, cx, |ops, job, cx| {
                    ops.start_adopt(job, src, cx)
                });
            })
            .ok();
        })
        .detach();
    }

    fn backup_now(&mut self, cx: &mut Context<Self>) {
        let started = self.start_with(OpKind::Backup, cx, |ops, job, cx| {
            ops.start(job, OpKind::Backup, true, cx)
        });
        if started {
            cx.emit(NavEvent::Go(Screen::Job(self.job.clone())));
        }
    }

    fn on_ops_event(&mut self, _: Entity<OpsState>, ev: &OpsEvent, cx: &mut Context<Self>) {
        let OpsEvent::Finished {
            job,
            kind,
            result,
            aborted,
            ..
        } = ev;
        if self.created.is_none() || *job != self.job {
            return;
        }
        match (kind, result) {
            (OpKind::Init | OpKind::Adopt, Ok(())) => {
                self.repo_done = true;
                self.repo_error = None;
                // 密碼檔已出現，讓排程器立刻接手，第 6 步才看得到下次備份時間
                scheduler::refresh(cx);
            }
            (OpKind::Init | OpKind::Adopt, Err(_)) if *aborted => {
                self.notice = Some(format!("已中止{}", kind.label()).into());
            }
            (OpKind::Init | OpKind::Adopt, Err(e)) => {
                self.repo_error = Some(format!("{}失敗\n{e}", kind.label()));
            }
            (OpKind::Export, Ok(())) => {
                self.exported = self.ops.read(cx).exported(job).cloned();
                self.offline_done = true;
            }
            _ => {
                if let Some(msg) = ev.failure_notice() {
                    self.notice = Some(msg.into());
                }
            }
        }
        cx.notify();
    }

    // ---- 畫面 ----

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("to-overview")
                    .flex_shrink_0()
                    .small()
                    .label("← 總覽")
                    .disabled(self.creating)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(NavEvent::Go(Screen::Overview)))),
            )
            .child(div().flex_shrink_0().font_weight(FontWeight::BOLD).child(
                if self.created.is_some() {
                    format!("新增任務：{}", self.job)
                } else {
                    "新增任務".into()
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .truncate()
                    .children(self.notice.clone()),
            )
    }

    fn steps_bar(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let current = self.step.number();
        h_flex()
            .gap_3()
            .flex_wrap()
            .px_3()
            .py_2()
            .children(Step::ALL.iter().map(|s| {
                let n = s.number();
                let (color, weight) = if n == current {
                    (theme.foreground, FontWeight::BOLD)
                } else {
                    (theme.muted_foreground, FontWeight::NORMAL)
                };
                let mark = if n < current { "✔" } else { "" };
                div()
                    .text_color(color)
                    .font_weight(weight)
                    .child(format!("{mark}{n}. {}", s.title()))
            }))
    }

    fn row(label: &'static str, value: impl IntoElement) -> Div {
        h_flex()
            .items_start()
            .gap_3()
            .child(div().w(rems(LABEL_W)).flex_shrink_0().pt_1().child(label))
            .child(v_flex().flex_1().min_w_0().gap_1().child(value))
    }

    fn error_line(text: Option<String>, cx: &App) -> Option<Div> {
        text.map(|t| div().text_color(cx.theme().danger).child(t))
    }

    fn card(cx: &App) -> Div {
        v_flex()
            .gap_3()
            .p_3()
            .border_1()
            .rounded_md()
            .border_color(cx.theme().border)
    }

    fn template_step(&self, cx: &mut Context<Self>) -> Div {
        let group = RadioGroup::vertical("templates")
            .children(TEMPLATES.iter().map(|t| {
                Radio::new(SharedString::from(format!("tpl-{}", t.name))).label(format!(
                    "{} —— {}",
                    t.name,
                    t.description()
                ))
            }))
            .selected_index(Some(self.template))
            .on_click(cx.listener(|this, ix: &usize, window, cx| {
                if *ix != this.template && *ix < TEMPLATES.len() {
                    this.set_template(*ix, window, cx);
                }
            }));
        Self::card(cx)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("選擇模板"))
            .child(group)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("保留策略、排除清單與後端參數的預設值由模板提供，建立後可直接編輯檔案修改。"),
            )
    }

    fn remote_field(&self, err: Option<String>, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let list = match &self.remotes {
            None => v_flex().child(div().text_color(muted).child("查詢 rclone remote 中…")),
            Some(Ok(list)) if !list.is_empty() => v_flex().child(
                div()
                    .w(rems(20.))
                    .child(Select::new(&self.remote).small().placeholder("選擇 remote")),
            ),
            Some(res) => {
                let detail = res.as_ref().err().cloned();
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_color(cx.theme().warning)
                            .child("找不到 rclone remote，請先執行 `rclone config` 建立"),
                    )
                    .when_some(detail, |el, d| {
                        el.child(div().text_xs().text_color(muted).child(d))
                    })
            }
        };
        v_flex()
            .gap_1()
            .child(
                h_flex().gap_2().items_start().child(list).child(
                    Button::new("reload-remotes")
                        .small()
                        .label("重新整理")
                        .loading(self.remotes_loading)
                        .on_click(cx.listener(|this, _, window, cx| this.load_remotes(window, cx))),
                ),
            )
            .children(Self::error_line(err, cx))
    }

    fn sources_field(&self, err: Option<String>, cx: &mut Context<Self>) -> Div {
        let warn = cx.theme().warning;
        let removable = self.sources.len() > 1;
        let rows = self.sources.iter().map(|row| {
            let id = row.id;
            let value = row.input.read(cx).value().trim().to_string();
            let missing =
                matches!(&row.checked, Some((v, false)) if *v == value) && !value.is_empty();
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(rems(22.5)).child(Input::new(&row.input).small()))
                        .child(
                            Button::new(("pick-source", id))
                                .small()
                                .label("選擇資料夾…")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_source(id, window, cx)
                                })),
                        )
                        .when(removable, |el| {
                            el.child(
                                Button::new(("remove-source", id))
                                    .small()
                                    .ghost()
                                    .label("移除")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.sources.retain(|r| r.id != id);
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .when(missing, |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(warn)
                            .child("⚠ 此路徑目前不存在，備份將會失敗。若確定無誤，可保留此設定。"),
                    )
                })
        });
        let rows: Vec<Div> = rows.collect();
        v_flex()
            .gap_2()
            .children(rows)
            .child(
                h_flex().child(
                    Button::new("add-source")
                        .small()
                        .label("＋ 新增來源")
                        .on_click(cx.listener(|this, _, window, cx| this.add_source(window, cx))),
                ),
            )
            .children(Self::error_line(err, cx))
    }

    fn basics_step(&self, cx: &mut Context<Self>) -> Div {
        let errors = self.basics_errors(cx);
        let tried = self.tried_basics;
        let name_typed = !self.name.read(cx).value().is_empty();
        let repo_typed = !self.repo_path.read(cx).value().trim().is_empty();
        let err = |f: Field, live: bool| {
            (tried || live)
                .then(|| errors.iter().find(|e| e.0 == f).map(|e| e.1.clone()))
                .flatten()
        };
        let muted = cx.theme().muted_foreground;
        let t = self.template();
        let repo_help = if t.needs_remote() {
            "rclone remote 上的位置。若沿用既有 repo，請填入既有的值。".to_string()
        } else {
            format!(
                "本機或 NAS 的絕對路徑，例如 {}。若沿用既有 repo，請填入既有的值。",
                example_local_repo(Os::HOST, "<名稱>")
            )
        };
        let choice = RadioGroup::horizontal("repo-choice")
            .child(Radio::new("repo-new").label("建立新的 repository"))
            .child(Radio::new("repo-existing").label("沿用既有的 repository"))
            .selected_index(Some(match self.repo {
                RepoChoice::New => 0,
                RepoChoice::Existing => 1,
            }))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.repo = if *ix == 0 {
                    RepoChoice::New
                } else {
                    RepoChoice::Existing
                };
                cx.notify();
            }));

        Self::card(cx)
            .child(Self::row(
                "任務名稱",
                v_flex()
                    .gap_1()
                    .child(div().w(rems(22.5)).child(Input::new(&self.name).small()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("同時作為 rustic profile 名稱、快照 label 與任務目錄名稱。僅限 ASCII 英數字與 - _ ."),
                    )
                    .children(Self::error_line(err(Field::Name, name_typed), cx)),
            ))
            .child(Self::row("來源", self.sources_field(err(Field::Sources, false), cx)))
            .when(t.needs_remote(), |el| {
                el.child(Self::row("rclone remote", self.remote_field(err(Field::Remote, false), cx)))
            })
            .child(Self::row(
                "repo 路徑",
                v_flex()
                    .gap_1()
                    .child(div().w(rems(22.5)).child(Input::new(&self.repo_path).small()))
                    .child(div().text_xs().text_color(muted).child(repo_help))
                    .children(Self::error_line(err(Field::RepoPath, repo_typed), cx)),
            ))
            .child(Self::row("repository", choice))
    }

    fn schedule_block(&self, backup: bool, cx: &mut Context<Self>) -> Div {
        let editor = if backup { &self.backup } else { &self.maintain };
        let muted = cx.theme().muted_foreground;
        let skipped: Vec<Div> = match (&self.loaded, backup) {
            (Some(l), true) => l
                .skipped
                .iter()
                .map(|(at, who)| {
                    div().text_xs().text_color(muted).child(format!(
                        "偵測到 {who} 已排程於 {at}，本任務改排程於 {}（可自行修改）",
                        at.plus_hours(1)
                    ))
                })
                .collect(),
            _ => vec![],
        };
        let title = if backup {
            "備份"
        } else {
            "維護（forget + prune + check）"
        };
        Self::card(cx)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(editor.clone())
            .children(skipped)
    }

    /// 排程步驟下方預設收合的「進階」區。欄位錯誤即時顯示。
    fn advanced_block(&self, cx: &mut Context<Self>) -> Div {
        let open = self.advanced_open;
        let header = div()
            .id("advanced-toggle")
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .child(if open { "▾ 進階" } else { "▸ 進階" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.advanced_open = !this.advanced_open;
                cx.notify();
            }));
        let mut card = Self::card(cx).child(header);
        if !open {
            return card;
        }
        let errors = self.advanced_form(cx).to_params().err().unwrap_or_default();
        let theme = cx.theme();
        let (muted, warn) = (theme.muted_foreground, theme.warning);
        card = card.child(div().text_color(warn).child(
            "這些參數在建立 repository 後即無法變更。\
             若在後續步驟選擇沿用既有 repository，將不會使用這些 init 參數。",
        ));
        for (input, (k, label, help)) in self.advanced.iter().zip(ADV_FIELDS) {
            let err = errors.iter().find(|e| e.0 == k).map(|e| e.1.clone());
            card = card.child(Self::row(
                label,
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(div().w(rems(10.)).child(Input::new(input).small()))
                            .child(div().text_xs().text_color(muted).child(help)),
                    )
                    .children(Self::error_line(err, cx)),
            ));
        }
        card
    }

    /// 確認步驟「進階參數」列：與模板預設不同的欄位逐項列出。
    fn advanced_summary(&self, cx: &App) -> Div {
        let cur = self.advanced_form(cx);
        let shown = |s: &str| {
            let s = s.trim();
            if s.is_empty() {
                "rustic 預設".to_string()
            } else {
                s.to_string()
            }
        };
        let lines: Vec<Div> = ADV_FIELDS
            .iter()
            .filter_map(|&(k, label, _)| {
                let (c, d) = (adv_text(&cur, k), adv_text(&self.advanced_defaults, k));
                (c.trim() != d.trim())
                    .then(|| div().child(format!("{label}：{}（模板 {}）", shown(c), shown(d))))
            })
            .collect();
        if lines.is_empty() {
            v_flex().child("沿用模板")
        } else {
            v_flex().children(lines)
        }
    }

    fn confirm_step(&self, cx: &mut Context<Self>) -> Div {
        let t = self.template();
        let b = self.basics(cx);
        let (backup, maintain) = self.schedules(cx);
        let sched = |r: Result<Schedule, String>| match r {
            Ok(s) => schedule_text(&s.to_string()),
            Err(e) => e,
        };
        let theme = cx.theme();
        let (muted, success, link) = (theme.muted_foreground, theme.success, theme.link);
        let name = if self.created.is_some() {
            self.job.clone()
        } else {
            b.name.clone()
        };
        let (profile, helper) = match &self.layout {
            Some(l) => (l.rustic_profile(&name), l.job(&name).helper_file()),
            None => (PathBuf::new(), PathBuf::new()),
        };
        let summary = v_flex()
            .gap_1()
            .child(Self::row("模板", div().child(t.name)))
            .child(Self::row("任務名稱", div().child(name.clone())))
            .child(Self::row(
                "來源",
                v_flex().children(source_list(&b.sources).into_iter().map(|s| div().child(s))),
            ))
            .when(t.needs_remote(), |el| {
                el.child(Self::row("rclone remote", div().child(b.remote.clone())))
            })
            .child(Self::row(
                "repo 路徑",
                div().child(b.repo_path.trim().to_string()),
            ))
            .child(Self::row(
                "repository",
                div().child(match b.repo {
                    RepoChoice::New => "建立新的",
                    RepoChoice::Existing => "沿用既有的",
                }),
            ))
            .child(Self::row("備份排程", div().child(sched(backup))))
            .child(Self::row("維護排程", div().child(sched(maintain))))
            .child(Self::row("進階參數", self.advanced_summary(cx)));

        let files = v_flex()
            .gap_1()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if self.created.is_some() {
                        "已寫出"
                    } else {
                        "會寫出"
                    }),
            )
            .child(Self::row(
                "rustic profile",
                div().child(profile.display().to_string()),
            ))
            .child(Self::row(
                "kurabak.toml",
                div().child(helper.display().to_string()),
            ));

        // 建立之後只留檔案路徑與檢查清單，「下一步」不必捲動就看得到
        let mut card = Self::card(cx)
            .when(self.created.is_none(), |el| el.child(summary))
            .child(files);
        match &self.created {
            None => {
                card = card
                    .child(div().text_xs().text_color(muted).child(
                        "按下「建立」後才會寫入這兩個檔案，不會變更遠端。已存在的檔案不會被覆寫。",
                    ))
                    .child(
                        h_flex().child(
                            Button::new("create")
                                .small()
                                .primary()
                                .label("建立")
                                .loading(self.creating)
                                .disabled(self.creating)
                                .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                        ),
                    )
                    .children(self.create_error_view.as_ref().map(|(_, p)| p.clone()));
            }
            Some(created) => {
                let (p, h) = (created.profile.clone(), created.helper.clone());
                let open_link = |id: &'static str, text: &'static str, path: PathBuf| {
                    div()
                        .id(id)
                        .text_color(link)
                        .underline()
                        .cursor_pointer()
                        .child(text)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_file(path.clone(), cx)),
                        )
                };
                let checking = self
                    .checks
                    .as_ref()
                    .is_some_and(|(v, _)| v.read(cx).running());
                card = card
                    .child(div().text_color(success).child("✔ 已建立。兩個檔案皆附有註解，init 前請先檢閱：[init] 的參數僅能於 init 時設定。"))
                    .child(
                        h_flex()
                            .gap_4()
                            .flex_wrap()
                            .child(open_link("open-profile", "用編輯器開啟 rustic profile", p))
                            .child(open_link("open-helper", "用編輯器開啟 kurabak.toml", h)),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("檢查設定"))
                            .child(
                                Button::new("rerun-checks")
                                    .small()
                                    .label("重新檢查")
                                    .loading(checking)
                                    .on_click(cx.listener(|this, _, _, cx| this.run_checks(cx))),
                            )
                            .child(div().text_xs().text_color(muted).child("修改檔案後請按「重新檢查」")),
                    )
                    .children(self.checks.as_ref().map(|(v, _)| {
                        div().p_2().border_1().rounded_md().border_color(cx.theme().border).child(v.clone())
                    }));
            }
        }
        card
    }

    fn repository_step(&self, cx: &mut Context<Self>) -> Div {
        let run = self.ops.read(cx).running(&self.job).map(|r| r.kind);
        let theme = cx.theme();
        let (muted, success) = (theme.muted_foreground, theme.success);
        let running = matches!(run, Some(OpKind::Init | OpKind::Adopt));
        let busy = run.is_some();
        let (text, action): (&str, AnyElement) = match self.repo {
            RepoChoice::New => (
                "在目的地建立 repository，並產生此任務的 repo 密碼檔。",
                Button::new("init")
                    .small()
                    .primary()
                    .label(if run == Some(OpKind::Init) {
                        "建立中…"
                    } else {
                        "建立 repository"
                    })
                    .loading(run == Some(OpKind::Init))
                    .disabled(busy || self.repo_done)
                    .on_click(cx.listener(|this, _, _, cx| this.start_init(cx)))
                    .into_any_element(),
            ),
            RepoChoice::Existing => (
                "選擇原有的 repo 密碼檔：將複製至此任務的密碼檔位置（已存在則拒絕），再以唯讀的 rustic 指令確認可開啟 repository。",
                Button::new("adopt")
                    .small()
                    .primary()
                    .label(if run == Some(OpKind::Adopt) {
                        "確認中…"
                    } else {
                        "選擇原有的密碼檔…"
                    })
                    .loading(run == Some(OpKind::Adopt))
                    .disabled(busy || self.repo_done)
                    .on_click(cx.listener(|this, _, window, cx| this.adopt(window, cx)))
                    .into_any_element(),
            ),
        };
        let tasks = Screen::Tasks {
            job: Some(self.job.clone()),
            select: None,
            back: Back::Job(self.job.clone()),
        };
        Self::card(cx)
            .child(div().child(text))
            .child(
                h_flex()
                    .gap_3()
                    .child(action)
                    .children(OpsState::abort_button(&self.ops, &self.job, cx))
                    .when(running && self.repo == RepoChoice::New, |el| {
                        el.child(
                            Button::new("to-tasks")
                                .small()
                                .ghost()
                                .label("前往執行紀錄查看輸出")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(NavEvent::Go(tasks.clone()))
                                })),
                        )
                    }),
            )
            .when(running, |el| {
                el.child(div().text_xs().text_color(muted).child(
                    "離開精靈不會中斷執行；之後可於任務頁查看結果，並在該頁繼續進行離線保存。",
                ))
            })
            .when(self.repo_done, |el| {
                el.child(div().text_color(success).child("✔ 完成"))
            })
            .children(self.repo_error_view.as_ref().map(|(_, p)| p.clone()))
    }

    fn offline_step(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (muted, success, warn) = (theme.muted_foreground, theme.success, theme.warning);
        let exporting = self.ops.read(cx).exporting(&self.job);
        let job = self.job.clone();
        let mut card = Self::card(cx)
            .child(div().child(
                "repo 密碼檔目前僅存於本機；一旦遺失，將無法再開啟此 repository。\
                 排程隨時可能開始首次備份，建議立即將設定與密碼離線保存。",
            ))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("export")
                            .small()
                            .primary()
                            .label("離線保存…")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(NavEvent::Go(Screen::Export(job.clone())))
                            })),
                    )
                    .when(!self.offline_done, |el| {
                        el.child(Button::new("later").small().label("稍後處理").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.offline_done = true;
                                cx.notify();
                            }),
                        ))
                    })
                    .when(exporting, |el| {
                        el.child(div().text_color(muted).child("建立備份包中…"))
                    }),
            );
        card = match &self.exported {
            Some(path) => card.child(
                div()
                    .text_color(success)
                    .child(format!("✔ 已建立備份包：{}", path.display())),
            ),
            None if self.offline_done => card.child(
                div()
                    .text_color(warn)
                    .child("⚠ 尚未離線保存：任務頁與總覽將持續提醒，直到完成離線保存。"),
            ),
            None => card,
        };
        if !self.offline_done {
            return card;
        }

        let backing_up = self
            .ops
            .read(cx)
            .running(&self.job)
            .is_some_and(|r| r.kind == OpKind::Backup);
        let first = match scheduler::slot(cx, &self.job, TaskKind::Backup) {
            _ if backing_up => "首次備份已開始。".to_string(),
            Some(SlotView::Next(t)) => {
                format!("排程將於 {} 開始首次備份。", recent_when(t, now()))
            }
            view => format!(
                "下次備份：{}",
                slot_text(view.as_ref(), scheduler::health(cx), now()).1
            ),
        };
        let job = self.job.clone();
        card.child(
            div()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(first),
        )
        .child(
            h_flex()
                .gap_3()
                .when(!backing_up, |el| {
                    el.child(
                        Button::new("backup-now")
                            .small()
                            .primary()
                            .label("立即備份")
                            .on_click(cx.listener(|this, _, _, cx| this.backup_now(cx))),
                    )
                })
                .child(Button::new("to-job").small().label("前往任務頁").on_click(
                    cx.listener(move |_, _, _, cx| cx.emit(NavEvent::Go(Screen::Job(job.clone())))),
                )),
        )
    }

    /// 「上一步」「下一步」。最後一步不顯示這一列。
    fn nav_bar(&self, cx: &mut Context<Self>) -> Div {
        let back = self.step.back(self.created.is_some());
        let can_next = match self.step {
            Step::Template | Step::Basics | Step::Schedule => true,
            Step::Confirm => self.created.is_some(),
            Step::Repository => self.repo_done,
            Step::Offline => false,
        };
        h_flex()
            .gap_3()
            .when_some(back, |el, _| {
                el.child(
                    Button::new("prev")
                        .small()
                        .label("上一步")
                        .disabled(self.creating)
                        .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                )
            })
            .child(
                Button::new("next")
                    .small()
                    .primary()
                    .label("下一步")
                    .disabled(!can_next)
                    .on_click(cx.listener(|this, _, window, cx| this.next(window, cx))),
            )
    }
}

impl Render for WizardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_panel(&mut self.create_error_view, self.create_error.clone(), cx);
        sync_panel(&mut self.repo_error_view, self.repo_error.clone(), cx);

        let content = match self.step {
            Step::Template => self.template_step(cx),
            Step::Basics => self.basics_step(cx),
            Step::Schedule => v_flex()
                .gap_3()
                .child(self.schedule_block(true, cx))
                .child(self.schedule_block(false, cx))
                .child(self.advanced_block(cx)),
            Step::Confirm => self.confirm_step(cx),
            Step::Repository => self.repository_step(cx),
            Step::Offline => self.offline_step(cx),
        };
        let body = v_flex()
            .gap_3()
            .p_3()
            .max_w(rems(51.25))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                "第 {}／{} 步：{}",
                self.step.number(),
                Step::ALL.len(),
                self.step.title()
            )))
            .child(content);

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(self.top_bar(cx))
            .child(self.steps_bar(cx))
            .child(
                div()
                    .id("wizard-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            // 最後一步沒有上一步（job 已建立）也沒有下一步，按鈕在內容裡
            .when(self.step != Step::Offline, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(self.nav_bar(cx)),
                )
            })
    }
}
