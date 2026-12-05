//! 真机探针：`LECTIO_PROBE=1` 启动时（`app/ios/run-device.sh --probe`），等全书排完，自己翻 24 页，
//! 把每次翻页的帧间隔和正文实际用的字体写进 Documents/probe.log（`run-device.sh --pull-probe` 取回）。
//! 看不到真机屏幕时，靠它知道 120Hz 有没有跑满、字体是不是和 Mac 上测试用的一样。

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui::{Context, FontId, px};
use lectio_core::flow::Locator;

use super::Reader;
use crate::ios::{self, FrameSample};

/// 从第 1 章章首往后翻 20 页（第 17 下跨进第 2 章），再往回翻 4 页。
const FORWARD_TURNS: usize = 20;
const BACKWARD_TURNS: usize = 4;
/// 翻页的弹簧约 0.45 秒落定（模拟器上 27 帧 × 16.7ms），等足 1 秒再翻下一页，两次翻页的帧不会混在一起。
const TURN_GAP: Duration = Duration::from_secs(1);

impl Reader {
    pub fn start_probe(log_path: PathBuf, cx: &mut Context<Self>) {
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

            // 排版在后台线程上跑，等它全部做完再翻，测到的只是翻页本身。
            loop {
                let laid_out = this.update(cx, |reader, _| {
                    reader.layout_key.is_some() && reader.chapters.iter().all(Option::is_some)
                });
                match laid_out {
                    Ok(true) => break,
                    Ok(false) => cx.background_executor().timer(TURN_GAP / 5).await,
                    Err(_) => return,
                }
            }

            let Ok(resume) = this.update(cx, |reader, cx| {
                let _ = log.write_all(reader.probe_fonts(cx).as_bytes());
                let resume = reader.anchor;
                reader.relocate(Locator {
                    spine_index: 2,
                    char_offset: 0,
                });
                cx.notify();
                resume
            }) else {
                return;
            };
            cx.background_executor().timer(TURN_GAP).await;

            let mut all_intervals = Vec::new();
            for turn in 0..FORWARD_TURNS + BACKWARD_TURNS {
                let forward = turn < FORWARD_TURNS;
                let started = this.update(cx, |reader, cx| {
                    ios::start_frame_log();
                    reader.turn_page(forward, 0.0);
                    cx.notify();
                });
                if started.is_err() {
                    return;
                }
                cx.background_executor().timer(TURN_GAP).await;
                let frames = ios::take_frame_log();
                let page = this
                    .update(cx, |reader, _| reader.page_number(reader.anchor))
                    .ok()
                    .flatten();
                let _ = writeln!(log, "{}", describe_turn(turn, forward, page, &frames));
                all_intervals.extend(intervals(&frames));
            }

            let late = all_intervals.iter().filter(|interval| interval.late).count();
            let ms: Vec<f64> = all_intervals.iter().map(|interval| interval.ms).collect();
            let (min, median, max) = spread(&ms);
            let _ = writeln!(
                log,
                "all turns: {} intervals, min {min:.2} median {median:.2} max {max:.2} ms, {late} late",
                ms.len()
            );
            let _ = this.update(cx, |reader, cx| {
                reader.relocate(resume);
                cx.notify();
            });
            let _ = writeln!(log, "done");
        })
        .detach();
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

/// 一次翻页一行。第一个间隔通常是空闲时的帧率：`render_frame` 看到动画开始后的下一帧才把 link 调到 120Hz。
fn describe_turn(
    turn: usize,
    forward: bool,
    page: Option<usize>,
    frames: &[FrameSample],
) -> String {
    let intervals = intervals(frames);
    let ms: Vec<f64> = intervals.iter().map(|interval| interval.ms).collect();
    let (min, median, max) = spread(&ms);
    let late = intervals.iter().filter(|interval| interval.late).count();
    let (_, period, _) = spread(&frames.iter().map(|f| f.period * 1000.0).collect::<Vec<_>>());
    let (_, _, work) = spread(&frames.iter().map(|f| f.work * 1000.0).collect::<Vec<_>>());
    let list: Vec<String> = ms.iter().map(|ms| format!("{ms:.1}")).collect();
    format!(
        "turn {turn:2} {} to page {}: {} frames, interval min {min:.2} median {median:.2} max {max:.2} ms, \
         {late} late, granted period median {period:.2} ms, longest work {work:.2} ms, intervals [{}]",
        if forward { "forward " } else { "backward" },
        page.map_or("?".to_string(), |page| page.to_string()),
        frames.len(),
        list.join(" "),
    )
}

fn spread(values: &[f64]) -> (f64, f64, f64) {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match (sorted.first(), sorted.get(sorted.len() / 2), sorted.last()) {
        (Some(&min), Some(&median), Some(&max)) => (min, median, max),
        _ => (f64::NAN, f64::NAN, f64::NAN),
    }
}
