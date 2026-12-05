//! 真机探针：`LECTIO_PROBE=1` 启动时（`app/ios/run-device.sh --probe`，模拟器上 `SIMCTL_CHILD_LECTIO_PROBE=1`），
//! 自己把阅读时的各种操作走一遍：打开、点按和拖动翻页（Slide、Fast Fade、Curl）、界面栏、Line Guide、选字、
//! 重排途中跨章、Scroll 惯性和拖动。每种操作一行，写进 Documents/probe.log（`run-device.sh --pull-probe` 取回）：
//! 帧数、每帧主线程上 GPUI 画一帧（排版、绘制、提交 Metal）花的时间、超过 120Hz 预算的帧和错过刷新的间隔。
//! 看不到真机屏幕时，靠它知道 120Hz 有没有跑满、哪种操作在掉帧。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{AsyncApp, Context, FontId, TouchDragEvent, TouchPhase, WeakEntity, point, px};
use lectio_core::flow::Locator;
use lectio_core::library::PageTurn;

use super::{Guide, Press, Reader};
use crate::ios::{self, FrameSample};

/// 120Hz 下一帧的预算。
const BUDGET_MS: f64 = 1000.0 / 120.0;

type Act = Box<dyn FnOnce(&mut Reader, &mut Context<Reader>)>;

thread_local! {
    // Curl 的每一下从点按到翻页控制器真的开始卷，毫秒。
    static CURL_WAITS: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

/// 一种操作：先做 `setup`（不计入），再依次做每一步，做完等它后面的时长；最后一步之后再等 `settle` 让动画落定。
struct Scenario {
    name: &'static str,
    setup: Vec<(Act, Duration)>,
    steps: Vec<(Act, Duration)>,
    settle: Duration,
}

impl Reader {
    pub fn start_probe(log_path: PathBuf, cx: &mut Context<Self>) {
        let opened = Instant::now();
        ios::start_frame_log();
        cx.spawn(async move |this, cx| {
            let mut log = match std::fs::File::create(&log_path) {
                Ok(log) => log,
                Err(error) => {
                    eprintln!("lectio: 建不了 {}：{error}", log_path.display());
                    return;
                }
            };
            let unix_time = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            let _ = writeln!(log, "lectio probe, unix time {unix_time}");

            // 打开：从建好阅读器到第一章排好、到全书排完，这期间每一帧都记。
            let Some(first) = laid_out(&this, cx, false).await else {
                return;
            };
            let Some(all) = laid_out(&this, cx, true).await else {
                return;
            };
            let frames = ios::take_frame_log();
            let _ = writeln!(
                log,
                "open: first chapter {:.0} ms, whole book {:.0} ms",
                first.duration_since(opened).as_secs_f64() * 1000.0,
                all.duration_since(opened).as_secs_f64() * 1000.0,
            );
            let _ = writeln!(log, "{}", describe("open", &frames));

            let Ok((resume, fonts, saved)) = this.update(cx, |reader, cx| {
                let fonts = reader.probe_fonts(cx);
                let saved = (
                    reader.page_turn,
                    reader.guide,
                    reader.guide_toggled,
                    reader.theme,
                );
                (reader.anchor, fonts, saved)
            }) else {
                return;
            };
            let _ = writeln!(
                log,
                "book {:?}, {} spine items, page turn {:?} (restored at the end)",
                this.update(cx, |reader, _| reader.title.to_string())
                    .unwrap_or_default(),
                this.update(cx, |reader, _| reader.chapters.len())
                    .unwrap_or_default(),
                saved.0,
            );
            let _ = log.write_all(fonts.as_bytes());

            // LECTIO_PROBE_ONLY 写成操作名的一部分（如 `chrome`）就只走名字含它的几种，剖析时用。
            let only = std::env::var("LECTIO_PROBE_ONLY").unwrap_or_default();
            for scenario in scenarios()
                .into_iter()
                .filter(|scenario| scenario.name.contains(only.as_str()))
            {
                if laid_out(&this, cx, true).await.is_none() {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                for (act, wait) in scenario.setup {
                    if this
                        .update(cx, |reader, cx| {
                            act(reader, cx);
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    cx.background_executor().timer(wait).await;
                }
                let before = this.update(cx, |reader, _| reader.probe_state()).ok();
                ios::start_frame_log();
                let mut slowest_act = Duration::ZERO;
                for (act, wait) in scenario.steps {
                    let Ok(took) = this.update(cx, |reader, cx| {
                        let started = Instant::now();
                        act(reader, cx);
                        cx.notify();
                        started.elapsed()
                    }) else {
                        return;
                    };
                    slowest_act = slowest_act.max(took);
                    cx.background_executor().timer(wait).await;
                }
                cx.background_executor().timer(scenario.settle).await;
                let frames = ios::take_frame_log();
                let after = this.update(cx, |reader, _| reader.probe_state()).ok();
                let curl = CURL_WAITS.with(|waits| std::mem::take(&mut *waits.borrow_mut()));
                let _ = writeln!(
                    log,
                    "{}, slowest act {:.2} ms{}\n    state {} -> {}",
                    describe(scenario.name, &frames),
                    slowest_act.as_secs_f64() * 1000.0,
                    if curl.is_empty() {
                        String::new()
                    } else {
                        let (min, median, max) = spread(&curl);
                        format!(
                            ", tap to curl start min {min:.0} median {median:.0} max {max:.0} ms"
                        )
                    },
                    before.unwrap_or_default(),
                    after.unwrap_or_default(),
                );
            }

            // 探针改过的设置照原样存回去，下次启动和探针之前一样。
            let _ = this.update(cx, |reader, cx| {
                (
                    reader.page_turn,
                    reader.guide,
                    reader.guide_toggled,
                    reader.theme,
                ) = saved;
                reader.save_settings();
                reader.relocate(resume);
                cx.notify();
            });
            let _ = writeln!(log, "done");
        })
        .detach();
    }

    /// 每种操作前后各记一次，看操作是不是真的发生了：页码、位置、Scroll 的偏移、选区、字号和主题。
    fn probe_state(&self) -> String {
        format!(
            "[page {:?} at {}:{} scroll.y {:.0} selecting {} font {} theme {}]",
            self.page_number(self.reading_at()),
            self.at.spine,
            self.at.page,
            self.scroll.y,
            self.selecting.is_some(),
            self.font_step,
            self.theme,
        )
    }

    /// 正文字形实际落在哪些字体上。`get_font_for_id` 只认得按请求直接解析出来的字体，
    /// 认不出的那些是系统按字符补上的回退字体；字体度量拿来和 Mac 上测试时的苹方对照。
    fn probe_fonts(&self, cx: &Context<Self>) -> String {
        let Some(key) = &self.layout_key else {
            return "fonts: not laid out\n".to_string();
        };
        let text_system = cx.text_system();
        let installed = text_system
            .all_font_names()
            .iter()
            .any(|name| *name == key.family);
        let mut out = format!(
            "body font requested: {} weight {} at {}pt, family installed: {installed}\n",
            key.family, key.weight.0, key.font_size
        );
        let mut glyphs_by_font: BTreeMap<usize, usize> = BTreeMap::new();
        for page in self.pages(2).into_iter().flat_map(|pages| pages.iter()) {
            for run in page.runs.iter().filter(|run| run.size == key.font_size) {
                *glyphs_by_font.entry(run.font).or_default() += run.glyphs.len();
            }
        }
        for (id, glyphs) in glyphs_by_font {
            let font_id = FontId(id);
            let resolved = match text_system.get_font_for_id(font_id) {
                Some(font) => format!(
                    "resolved directly as {} weight {}",
                    font.family, font.weight.0
                ),
                None => "a fallback face, not the requested family".to_string(),
            };
            let size = px(key.font_size);
            let _ = writeln!(
                out,
                "body font id {id}: {glyphs} glyphs in chapter 1, {resolved}, units/em {}, ascent {:.3} descent {:.3}",
                text_system.units_per_em(font_id),
                f32::from(text_system.ascent(font_id, size)),
                f32::from(text_system.descent(font_id, size)),
            );
        }
        out
    }
}

/// 等到排版齐了（`whole`：全书；否则读者所在的一章），返回那一刻。阅读器关掉了就是 None。
async fn laid_out(this: &WeakEntity<Reader>, cx: &mut AsyncApp, whole: bool) -> Option<Instant> {
    loop {
        let ready = this
            .update(cx, |reader, _| {
                reader.layout_key.is_some()
                    && reader.shown_generation == reader.generation
                    && if whole {
                        reader.chapters.iter().all(Option::is_some)
                    } else {
                        reader.pages(reader.anchor.spine_index).is_some()
                    }
            })
            .ok()?;
        if ready {
            return Some(Instant::now());
        }
        cx.background_executor()
            .timer(Duration::from_millis(5))
            .await;
    }
}

fn act(
    act: impl FnOnce(&mut Reader, &mut Context<Reader>) + 'static,
    wait: Duration,
) -> (Act, Duration) {
    (Box::new(act), wait)
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// 手指从 `from` 拖到 `to`，用时 `duration`，每 8ms 报一次位置，像 120Hz 屏上的触摸采样。
fn drag(from: (f32, f32), to: (f32, f32), duration: Duration) -> Vec<(Act, Duration)> {
    let samples = (duration.as_millis() / 8).max(1) as usize;
    let at = move |share: f32| {
        point(
            px(from.0 + (to.0 - from.0) * share),
            px(from.1 + (to.1 - from.1) * share),
        )
    };
    let event = move |phase, share| TouchDragEvent {
        phase,
        start_position: at(0.0),
        position: at(share),
    };
    let mut steps = vec![act(
        move |reader, cx| reader.touch(&event(TouchPhase::Started, 0.0), cx),
        ms(8),
    )];
    for sample in 1..=samples {
        let share = sample as f32 / samples as f32;
        steps.push(act(
            move |reader, cx| reader.touch(&event(TouchPhase::Moved, share), cx),
            ms(8),
        ));
    }
    steps.push(act(
        move |reader, cx| reader.touch(&event(TouchPhase::Ended, 1.0), cx),
        ms(0),
    ));
    steps
}

/// 换翻页方式，跳到第 `spine` 个 spine 项的开头。每种操作从没看过的一章开始：字形第一次画的代价才算得进去。
fn set_turn(page_turn: PageTurn, spine: usize) -> (Act, Duration) {
    act(
        move |reader, _| {
            reader.page_turn = page_turn;
            reader.relocate(Locator {
                spine_index: spine.min(reader.chapters.len().saturating_sub(1)),
                char_offset: 0,
            });
        },
        ms(500),
    )
}

fn scenarios() -> Vec<Scenario> {
    let turns = |forward: bool, count: usize, gap: u64| {
        (0..count)
            .map(|_| act(move |reader, _| reader.turn(forward, true), ms(gap)))
            .collect::<Vec<_>>()
    };
    let drags = |count: usize| {
        (0..count)
            .flat_map(|_| {
                let mut steps = drag((360.0, 500.0), (90.0, 510.0), ms(200));
                steps.push(act(|_, _| {}, ms(500)));
                steps
            })
            .collect::<Vec<_>>()
    };
    // 点一下，每 4ms 看一次翻页控制器开始卷了没有，记下等了多久。
    let curl_taps = |count: usize| {
        (0..count)
            .flat_map(|_| {
                let tapped = Rc::new(Cell::new(Instant::now()));
                let started: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
                let (tap_at, poll_started, log_started) =
                    (tapped.clone(), started.clone(), started.clone());
                std::iter::once(act(
                    move |reader, _| {
                        tap_at.set(Instant::now());
                        reader.turn(true, true);
                    },
                    ms(4),
                ))
                .chain((0..100).map(move |_| {
                    let started = poll_started.clone();
                    act(
                        move |reader, _| {
                            if started.get().is_none() && reader.curl_in_flight() {
                                started.set(Some(Instant::now()));
                            }
                        },
                        ms(4),
                    )
                }))
                .chain(std::iter::once(act(
                    move |_, _| {
                        if let Some(started) = log_started.get() {
                            let wait = started.duration_since(tapped.get());
                            CURL_WAITS
                                .with(|waits| waits.borrow_mut().push(wait.as_secs_f64() * 1000.0));
                        }
                    },
                    ms(400),
                )))
            })
            .collect::<Vec<_>>()
    };
    let once = |step: (Act, Duration)| std::iter::once(step);
    vec![
        // 往后点 20 下（跨进下一章），再往回 4 下：往回的几页刚画过。
        Scenario {
            name: "slide tap",
            setup: vec![set_turn(PageTurn::Slide, 2)],
            steps: turns(true, 20, 600)
                .into_iter()
                .chain(turns(false, 4, 600))
                .collect(),
            settle: ms(600),
        },
        // 点得比翻页落定还快。
        Scenario {
            name: "slide rapid taps",
            setup: vec![set_turn(PageTurn::Slide, 5)],
            steps: turns(true, 12, 120),
            settle: ms(600),
        },
        Scenario {
            name: "slide drag",
            setup: vec![set_turn(PageTurn::Slide, 8)],
            steps: drags(10),
            settle: ms(600),
        },
        Scenario {
            name: "fast fade tap",
            setup: vec![set_turn(PageTurn::FastFade, 11)],
            steps: turns(true, 12, 400),
            settle: ms(400),
        },
        Scenario {
            name: "curl tap",
            setup: vec![set_turn(PageTurn::Curl, 14)],
            steps: curl_taps(8),
            settle: ms(800),
        },
        Scenario {
            name: "chrome toggle",
            setup: vec![set_turn(PageTurn::Slide, 17)],
            steps: (0..6)
                .map(|index| {
                    act(
                        move |reader, _| {
                            reader.set_overlay(if index % 2 == 0 {
                                super::Overlay::Chrome
                            } else {
                                super::Overlay::None
                            })
                        },
                        ms(500),
                    )
                })
                .collect(),
            settle: ms(300),
        },
        Scenario {
            name: "line guide",
            setup: vec![set_turn(PageTurn::Slide, 19)],
            steps: once(act(
                |reader, cx| reader.on_native(crate::native::Event::LineGuideOn, cx),
                ms(400),
            ))
            .chain((0..24).map(|_| act(|reader, _| reader.move_guide(true), ms(150))))
            .chain(once(act(
                |reader, cx| reader.on_native(crate::native::Event::LineGuideOff, cx),
                ms(400),
            )))
            .collect(),
            settle: ms(3500),
        },
        Scenario {
            name: "select text",
            setup: vec![set_turn(PageTurn::Slide, 22)],
            steps: once(act(
                |reader, _| reader.long_press(Press::Began, point(px(120.0), px(300.0))),
                ms(16),
            ))
            .chain((1..=50).map(|step| {
                let y = 300.0 + step as f32 * 6.0;
                let x = 120.0 + step as f32 * 3.0;
                act(
                    move |reader, _| reader.long_press(Press::Moved, point(px(x), px(y))),
                    ms(8),
                )
            }))
            .chain(once(act(
                |reader, _| reader.long_press(Press::Ended, point(px(270.0), px(600.0))),
                ms(600),
            )))
            .chain(once(act(|reader, _| reader.clear_selection(), ms(300))))
            .collect(),
            settle: ms(300),
        },
        // 换主题、字号：旧字淡出、空白、新字淡入，各换过去再换回来。
        Scenario {
            name: "theme + font size",
            setup: vec![set_turn(PageTurn::Slide, 24)],
            steps: [
                |reader: &mut Reader| (if reader.theme == 0 { 1 } else { 0 }, reader.font_step),
                |reader: &mut Reader| (if reader.theme == 0 { 1 } else { 0 }, reader.font_step),
                |reader: &mut Reader| (reader.theme, reader.font_step + 1),
                |reader: &mut Reader| (reader.theme, reader.font_step - 1),
            ]
            .into_iter()
            .map(|style| {
                act(
                    move |reader, _| {
                        let (theme, font_step) = style(reader);
                        reader.restyle_to(theme, font_step);
                    },
                    ms(1500),
                )
            })
            .collect(),
            settle: ms(300),
        },
        // 换字号重排，读者所在一章先排好后马上往后连点，下一章落地时正赶上翻页。
        Scenario {
            name: "font size + turns",
            setup: vec![set_turn(PageTurn::Slide, 26)],
            steps: once(act(
                |reader, _| {
                    reader.font_step += 1;
                    if let Some(pages) = reader.pages(reader.at.spine) {
                        let last = pages.len().saturating_sub(2);
                        reader.relocate(Locator {
                            spine_index: reader.at.spine,
                            char_offset: pages[last].start,
                        });
                    }
                },
                ms(120),
            ))
            .chain(turns(true, 8, 150))
            .chain(once(act(|reader, _| reader.font_step -= 1, ms(100))))
            .chain(turns(true, 4, 150))
            .collect(),
            settle: ms(600),
        },
        // 换成 Scroll 要全书重排：这一下只记切换本身，重排完才开始下面的 Scroll 操作。
        Scenario {
            name: "switch to scroll",
            setup: Vec::new(),
            steps: vec![act(
                |reader, _| {
                    reader.page_turn = PageTurn::Scroll;
                    reader.guide = None;
                },
                ms(500),
            )],
            settle: ms(0),
        },
    ]
    .into_iter()
    .chain(scroll_scenarios())
    .collect()
}

/// Scroll 换了排法要等全书重排，所以惯性和拖动各自是一种操作，排完才开始。
fn scroll_scenarios() -> Vec<Scenario> {
    let fling = |velocity: f32| {
        act(
            move |reader, _| {
                reader.scroll.positioned = false;
                reader.scroll.velocity = velocity;
                reader.scroll.last_frame = Instant::now();
            },
            ms(2500),
        )
    };
    vec![
        Scenario {
            name: "scroll fling",
            setup: Vec::new(),
            steps: vec![fling(4000.0), fling(-4000.0), fling(2500.0)],
            settle: ms(500),
        },
        Scenario {
            name: "scroll drag",
            setup: Vec::new(),
            steps: (0..8)
                .flat_map(|_| {
                    let mut steps = drag((220.0, 750.0), (225.0, 250.0), ms(300));
                    steps.push(act(|reader, _| reader.scroll.velocity = 0.0, ms(300)));
                    steps
                })
                .collect(),
            settle: ms(300),
        },
        Scenario {
            name: "scroll guide",
            setup: Vec::new(),
            steps: std::iter::once(act(
                |reader, cx| reader.on_native(crate::native::Event::LineGuideOn, cx),
                ms(400),
            ))
            .chain((0..30).map(|_| act(|reader, _| reader.move_guide(true), ms(120))))
            .chain(std::iter::once(act(
                |reader, cx| {
                    reader.on_native(crate::native::Event::LineGuideOff, cx);
                    reader.guide_toggled.1 = Guide::Pending;
                },
                ms(400),
            )))
            .collect(),
            settle: ms(3500),
        },
    ]
}

/// 相邻两帧之间。比系统给的间隔长出一半以上，就是至少错过了一次刷新。
struct Interval {
    ms: f64,
    late: bool,
}

fn intervals(frames: &[FrameSample]) -> Vec<Interval> {
    frames
        .windows(2)
        .map(|pair| {
            let seconds = pair[1].timestamp - pair[0].timestamp;
            Interval {
                ms: seconds * 1000.0,
                late: seconds > 1.5 * pair[0].period,
            }
        })
        .collect()
}

/// 一种操作一行：只算 GPUI 真画了的帧（`drew`），空转的 link 回调不算。
fn describe(name: &str, frames: &[FrameSample]) -> String {
    let drawn: Vec<&FrameSample> = frames.iter().filter(|frame| frame.drew).collect();
    let work: Vec<f64> = drawn.iter().map(|frame| frame.work * 1000.0).collect();
    let over = work.iter().filter(|ms| **ms > BUDGET_MS).count();
    let (_, median, worst) = spread(&work);
    let p95 = percentile(&work, 0.95);
    let intervals = intervals(frames);
    let late = intervals.iter().filter(|interval| interval.late).count();
    let (_, _, longest) = spread(&intervals.iter().map(|i| i.ms).collect::<Vec<_>>());
    let (_, period, _) = spread(&frames.iter().map(|f| f.period * 1000.0).collect::<Vec<_>>());
    let mut worst_frames = work.clone();
    worst_frames.sort_by(|a, b| b.total_cmp(a));
    let worst_list: Vec<String> = worst_frames
        .iter()
        .take(5)
        .map(|ms| format!("{ms:.1}"))
        .collect();
    format!(
        "{name}: {} drawn of {} frames, work median {median:.2} p95 {p95:.2} worst {worst:.2} ms, \
         {over} over {BUDGET_MS:.2} ms, {late} late intervals (longest {longest:.1} ms), \
         period median {period:.2} ms, worst [{}]",
        drawn.len(),
        frames.len(),
        worst_list.join(" "),
    )
}

fn percentile(values: &[f64], share: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let index = ((sorted.len() as f64 - 1.0) * share).round() as usize;
    sorted.get(index).copied().unwrap_or(f64::NAN)
}

fn spread(values: &[f64]) -> (f64, f64, f64) {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match (sorted.first(), sorted.get(sorted.len() / 2), sorted.last()) {
        (Some(&min), Some(&median), Some(&max)) => (min, median, max),
        _ => (f64::NAN, f64::NAN, f64::NAN),
    }
}
