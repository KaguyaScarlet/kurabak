//! 一組排程（頻率、細項、時刻）的輸入元件，精靈與 job 頁共用。

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rustic_helper::job::Schedule;

use crate::model::overview::schedule_text;
use crate::model::wizard::{Freq, ScheduleForm};

const LABEL_W: f32 = 7.5;
const WEEKDAY_LABELS: [&str; 7] = ["週日", "週一", "週二", "週三", "週四", "週五", "週六"];

/// 任何輸入變動後 emit；父畫面據此重繪（例如「下一步」「儲存」的可用狀態）。
pub struct ScheduleChanged;

/// 一組排程（頻率、細項、時刻）的輸入元件，精靈與 job 頁共用。
pub struct ScheduleEditor {
    key: &'static str,
    freq: Freq,
    weekdays: [bool; 7],
    n_days: Entity<InputState>,
    month_day: Entity<InputState>,
    time: Entity<InputState>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ScheduleChanged> for ScheduleEditor {}

impl ScheduleEditor {
    /// `key` 讓同一畫面上的兩組元件 id 不衝突（例如 "b"、"m"）。
    pub fn new(
        key: &'static str,
        s: &Schedule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let f = ScheduleForm::from_schedule(s);
        let mut input = |v: &str| {
            let v = v.to_string();
            cx.new(|cx| InputState::new(window, cx).default_value(v))
        };
        let (n_days, month_day, time) = (input(&f.n_days), input(&f.month_day), input(&f.time));
        let subs = [&n_days, &month_day, &time]
            .into_iter()
            .map(|i| cx.subscribe(i, |_, _, _: &InputEvent, cx| Self::changed(cx)))
            .collect();
        Self {
            key,
            freq: f.freq,
            weekdays: f.weekdays,
            n_days,
            month_day,
            time,
            _subs: subs,
        }
    }

    pub fn form(&self, cx: &App) -> ScheduleForm {
        ScheduleForm {
            freq: self.freq,
            n_days: self.n_days.read(cx).value().to_string(),
            weekdays: self.weekdays,
            month_day: self.month_day.read(cx).value().to_string(),
            time: self.time.read(cx).value().to_string(),
        }
    }

    /// 換成另一個排程的值（重新載入、精靈套用建議時間用）。
    pub fn set(&mut self, s: &Schedule, window: &mut Window, cx: &mut Context<Self>) {
        let f = ScheduleForm::from_schedule(s);
        self.freq = f.freq;
        self.weekdays = f.weekdays;
        let values = [
            (&self.n_days, f.n_days),
            (&self.month_day, f.month_day),
            (&self.time, f.time),
        ];
        for (input, v) in values {
            input.update(cx, |s, cx| s.set_value(v, window, cx));
        }
        Self::changed(cx);
    }

    fn changed(cx: &mut Context<Self>) {
        cx.emit(ScheduleChanged);
        cx.notify();
    }

    fn row(label: &'static str, value: impl IntoElement) -> Div {
        h_flex()
            .items_start()
            .gap_3()
            .child(div().w(rems(LABEL_W)).flex_shrink_0().pt_1().child(label))
            .child(v_flex().flex_1().min_w_0().gap_1().child(value))
    }
}

impl Render for ScheduleEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.key;
        let freq_ix = Freq::ALL
            .iter()
            .position(|f| *f == self.freq)
            .unwrap_or_default();
        let freq = RadioGroup::horizontal(SharedString::from(format!("freq-{key}")))
            .children(Freq::ALL.iter().map(|f| {
                Radio::new(SharedString::from(format!("freq-{key}-{f:?}"))).label(f.label())
            }))
            .selected_index(Some(freq_ix))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(f) = Freq::ALL.get(*ix) {
                    this.freq = *f;
                }
                Self::changed(cx);
            }));
        let small_input =
            |state: &Entity<InputState>| div().w(rems(5.)).child(Input::new(state).small());
        let detail: Option<Div> = match self.freq {
            Freq::Daily => None,
            Freq::EveryNDays => Some(
                h_flex()
                    .gap_2()
                    .child("每幾天（1–365）")
                    .child(small_input(&self.n_days)),
            ),
            Freq::Weekly => Some(h_flex().gap_3().flex_wrap().children((0..7).map(|d| {
                Checkbox::new(SharedString::from(format!("wd-{key}-{d}")))
                    .label(WEEKDAY_LABELS[d])
                    .checked(self.weekdays[d])
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.weekdays[d] = *checked;
                        Self::changed(cx);
                    }))
            }))),
            Freq::Monthly => Some(
                h_flex()
                    .gap_2()
                    .child("每月幾號（1–28）")
                    .child(small_input(&self.month_day)),
            ),
        };
        let result = self.form(cx).to_schedule();
        let error = result.as_ref().err().cloned();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_3()
            .child(Self::row("頻率", freq))
            .children(detail.map(|d| Self::row("", d)))
            .child(Self::row("時間（HH:MM）", small_input(&self.time)))
            .when_some(result.as_ref().ok(), |el, s| {
                let text = format!("＝ {}", schedule_text(&s.to_string()));
                el.child(div().text_color(muted).child(text))
            })
            .children(error.map(|t| div().text_color(cx.theme().danger).child(t)))
    }
}
