use std::ops::Range;
use std::sync::Mutex;

use gpui::{Context, SharedString, Task};
use lectio_core::epub::Epub;
use lectio_core::flow::load_chapter;
use lectio_core::search::search_chapter;

use super::Reader;

/// 全书搜索：正在显示结果的查询、按书中顺序陆续到达的命中、还在不在搜，和这次打开以来搜过的查询（最近的在前）。
pub(super) struct Search {
    pub query: SharedString,
    pub found: Vec<Found>,
    pub searching: bool,
    pub recent: Vec<SharedString>,
    pub task: Task<()>,
}

/// 一处命中：第几个 spine 项、章内字符范围、所在句子和命中在句中的字节范围。
pub(super) struct Found {
    pub spine: usize,
    pub start: usize,
    pub end: usize,
    pub sentence: SharedString,
    pub hit: Range<usize>,
}

impl Reader {
    /// 提交一次查询，空串就是清空。在后台一章一章地找，每找完一章交回来一章，结果陆续出现在列表里
    /// （录屏第 43.8–46 秒）。换了查询，上一次没找完的任务随旧的 `Task` 一起丢掉，页上标出的旧命中也一起擦掉。
    pub(super) fn search(&mut self, query: SharedString, cx: &mut Context<Self>) {
        self.mark = None;
        let epub = self.epub.clone();
        let spines = self.chapters.len();
        let search = &mut self.search;
        search.found.clear();
        search.searching = !query.is_empty();
        search.query = query.clone();
        if query.is_empty() {
            search.task = Task::ready(());
            return;
        }
        search.recent.retain(|recent| *recent != query);
        search.recent.insert(0, query.clone());
        search.task = cx.spawn(async move |this, cx| {
            for spine in 0..spines {
                let (epub, query) = (epub.clone(), query.clone());
                let found = cx
                    .background_executor()
                    .spawn(async move { find(&epub, spine, &query) })
                    .await;
                let delivered = this.update(cx, |reader, cx| {
                    reader.search.found.extend(found);
                    cx.notify();
                });
                if delivered.is_err() {
                    return;
                }
            }
            this.update(cx, |reader, cx| {
                reader.search.searching = false;
                cx.notify();
            })
            .ok();
        });
    }

    /// 搜索面板要显示的全部内容。页码按当前排版现算，改了字号也对；那一章还没排好时没有页码。
    #[cfg(target_os = "ios")]
    pub(super) fn native_search(&self) -> crate::native::Search {
        use lectio_core::flow::Locator;

        use super::{Position, page_for};
        let results = self
            .search
            .found
            .iter()
            .map(|found| crate::native::SearchResult {
                chapter: self
                    .toc
                    .iter()
                    .rfind(|(_, spine)| *spine <= found.spine)
                    .map_or_else(|| self.title.clone(), |(title, _)| title.clone()),
                page: self.pages(found.spine).and_then(|pages| {
                    self.page_number(Position {
                        spine: found.spine,
                        page: page_for(pages, found.start),
                    })
                }),
                sentence: found.sentence.clone(),
                hit: found.hit.clone(),
                target: Locator {
                    spine_index: found.spine,
                    char_offset: found.start,
                },
                end: found.end,
            })
            .collect();
        crate::native::Search {
            query: self.search.query.clone(),
            results,
            searching: self.search.searching,
            recent: self.search.recent.clone(),
            dark: self.theme().dark,
        }
    }
}

/// 读出一章找 `query`。读不出来的章当作没有命中，排版那边会报错。
fn find(epub: &Mutex<Epub>, spine: usize, query: &str) -> Vec<Found> {
    let blocks = match epub.lock() {
        Ok(mut epub) => load_chapter(&mut epub, spine),
        Err(_) => return Vec::new(),
    };
    let Ok(blocks) = blocks else {
        return Vec::new();
    };
    search_chapter(&blocks, query)
        .into_iter()
        .map(|hit| Found {
            spine,
            start: hit.start,
            end: hit.end,
            sentence: hit.sentence.into(),
            hit: hit.hit,
        })
        .collect()
}
