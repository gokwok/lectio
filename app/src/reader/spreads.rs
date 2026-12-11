use std::collections::HashMap;

use lectio_core::epub::{Epub, PageDirection, PageSide};
use lectio_core::typeset::{Page, Rect};

use super::{Position, Reader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Page(Position),
    Loading,
    End,
}

fn adjacent(chapters: &[Option<Vec<Page>>], at: Position, forward: bool) -> Step {
    let Some(chapter) = chapters[at.spine].as_deref() else {
        return Step::Loading;
    };
    if forward && at.page + 1 < chapter.len() {
        return Step::Page(Position {
            page: at.page + 1,
            ..at
        });
    }
    if !forward && at.page > 0 {
        return Step::Page(Position {
            page: at.page - 1,
            ..at
        });
    }
    let Some(spine) = (if forward {
        at.spine.checked_add(1)
    } else {
        at.spine.checked_sub(1)
    }) else {
        return Step::End;
    };
    match chapters.get(spine) {
        None => Step::End,
        Some(None) => Step::Loading,
        Some(Some(pages)) => Step::Page(Position {
            spine,
            page: if forward { 0 } else { pages.len() - 1 },
        }),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Spread {
    first: Position,
    second: Option<Position>,
    side: PageSide,
}

impl Spread {
    pub(super) fn last(self) -> Position {
        self.second.unwrap_or(self.first)
    }

    pub(super) fn centered(self) -> bool {
        self.side == PageSide::Center
    }

    pub(super) fn leaves(self, width: f32) -> [Option<(Position, f32)>; 2] {
        if self.side == PageSide::Right {
            [self.second.map(|p| (p, 0.0)), Some((self.first, width))]
        } else {
            [Some((self.first, 0.0)), self.second.map(|p| (p, width))]
        }
    }
}

pub(super) struct ComicSpreads {
    sides: Vec<Option<PageSide>>,
    cover: Option<String>,
    resolved: HashMap<Position, Spread>,
}

impl ComicSpreads {
    pub(super) fn new(book: &Epub) -> Self {
        Self {
            sides: book.spine.iter().map(|item| item.page_side).collect(),
            cover: book.cover_image.clone(),
            resolved: HashMap::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.resolved.clear();
    }

    pub(super) fn at(&self, at: Position) -> Option<Spread> {
        self.resolved.get(&at).copied()
    }

    fn side(&self, at: Position, page: &Page) -> Option<PageSide> {
        let image = &page.images[0];
        if image.rect.width > image.rect.height {
            return Some(PageSide::Center);
        }
        if at.page == 0 {
            if let Some(side) = self.sides[at.spine] {
                return Some(side);
            }
            if at.spine == 0 && self.cover.as_ref() == Some(&image.href) {
                return Some(PageSide::Center);
            }
        }
        None
    }

    pub(super) fn resolve(
        &mut self,
        spine: usize,
        chapters: &mut [Option<Vec<Page>>],
        direction: PageDirection,
        area_for: impl Fn(PageSide) -> Option<Rect>,
    ) {
        let first_side = match direction {
            PageDirection::Ltr => PageSide::Left,
            PageDirection::Rtl => PageSide::Right,
        };
        let second_side = if first_side == PageSide::Left {
            PageSide::Right
        } else {
            PageSide::Left
        };
        let count = chapters[spine].as_ref().unwrap().len();
        let first = Position { spine, page: 0 };
        let preceding = match adjacent(chapters, first, false) {
            Step::Page(p) => Some(p),
            _ => None,
        };
        let following = match adjacent(
            chapters,
            Position {
                spine,
                page: count - 1,
            },
            true,
        ) {
            Step::Page(p) => Some(p),
            _ => None,
        };
        // An adjacent chapter may be waiting for either end of this one.
        for seed in preceding
            .into_iter()
            .chain((0..count).map(|page| Position { spine, page }))
            .chain(following)
        {
            let mut at = seed;
            loop {
                let page = &chapters[at.spine].as_ref().unwrap()[at.page];
                if !page.image_only || self.resolved.contains_key(&at) {
                    break;
                }
                let side = self.side(at, page);
                if side != Some(first_side) && side != Some(PageSide::Center) {
                    match adjacent(chapters, at, false) {
                        Step::Loading => break,
                        Step::Page(before) if !self.resolved.contains_key(&before) => {
                            let previous = &chapters[before.spine].as_ref().unwrap()[before.page];
                            if previous.image_only
                                && self.side(before, previous) != Some(second_side)
                            {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let next = adjacent(chapters, at, true);
                let mut second = None;
                if side.is_none() || side == Some(first_side) {
                    match next {
                        Step::Loading => break,
                        Step::Page(after) => {
                            let following = &chapters[after.spine].as_ref().unwrap()[after.page];
                            if following.image_only
                                && self
                                    .side(after, following)
                                    .is_none_or(|hint| hint == second_side)
                            {
                                second = Some(after);
                            }
                        }
                        Step::End => {}
                    }
                }
                let side = side.unwrap_or(if second.is_some() {
                    first_side
                } else {
                    PageSide::Center
                });
                let spread = Spread {
                    first: at,
                    second,
                    side,
                };
                for (p, side) in std::iter::once((at, side)).chain(second.map(|p| (p, second_side)))
                {
                    self.resolved.insert(p, spread);
                    let Some(area) = area_for(side) else {
                        continue;
                    };
                    let rect = &mut chapters[p.spine].as_mut().unwrap()[p.page].images[0].rect;
                    let fit = (area.width / rect.width).min(area.height / rect.height);
                    let (width, height) = (rect.width * fit, rect.height * fit);
                    *rect = Rect {
                        x: area.x + (area.width - width) * 0.5,
                        y: area.y + (area.height - height) * 0.5,
                        width,
                        height,
                    };
                }
                let Step::Page(after) = adjacent(chapters, second.unwrap_or(at), true) else {
                    break;
                };
                at = after;
            }
        }
    }
}

impl Reader {
    pub(super) fn spread_start(&self, at: Position) -> Position {
        if !self.spread {
            return at;
        }
        if let Some(spread) = self.comic_spreads.at(at) {
            return spread.first;
        }
        if self.page(at).is_some_and(|p| p.image_only) {
            return at;
        }
        Position {
            page: at.page / 2 * 2,
            ..at
        }
    }

    pub(super) fn spread_step(&self, at: Position, forward: bool) -> Step {
        if self.page(at).is_none() {
            return Step::Loading;
        }
        let mut edge = at;
        if self.spread {
            if self.page(at).is_some_and(|page| page.image_only) {
                let Some(spread) = self.comic_spreads.at(at) else {
                    return Step::Loading;
                };
                edge = if forward { spread.last() } else { spread.first };
            } else if forward && at.page + 1 < self.pages(at.spine).unwrap().len() {
                edge.page += 1;
            }
        }
        let step = adjacent(&self.chapters, edge, forward);
        let Step::Page(target) = step else {
            return step;
        };
        if self.spread
            && self.page(target).is_some_and(|p| p.image_only)
            && self.comic_spreads.at(target).is_none()
        {
            return Step::Loading;
        }
        Step::Page(self.spread_start(target))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use lectio_core::flow::load_chapter;
    use lectio_core::typeset::{ImagePageLayout, layout_image_pages};

    use super::*;

    #[test]
    fn paired_pages_finish_at_the_same_folio_in_either_reading_direction() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/image-plates.mobi");
        let temp = tempfile::tempdir().unwrap();
        let library =
            lectio_core::library::Library::open(&temp.path().join("books.sqlite")).unwrap();
        library.import(&path, 100).unwrap();
        let record = library
            .books(lectio_core::library::Sort::Recent, None)
            .unwrap()
            .remove(0);
        let mut book = Epub::open(record.file.as_deref().unwrap()).unwrap();
        let viewport = Rect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 700.0,
        };
        for direction in [PageDirection::Ltr, PageDirection::Rtl] {
            let mut spreads = ComicSpreads::new(&book);
            let mut chapters: Vec<Option<Vec<Page>>> =
                (0..book.spine.len()).map(|_| None).collect();
            for idx in 0..book.spine.len() {
                let blocks = load_chapter(&mut book, idx).unwrap();
                chapters[idx] = layout_image_pages(&blocks, ImagePageLayout::Single(viewport));
                spreads.resolve(idx, &mut chapters, direction, |_| Some(viewport));
            }
            // Unmarked cover, wide scan, the next two portrait pages, then a lone final page.
            for (spine, expected_folio) in [1, 2, 4, 4, 5].into_iter().enumerate() {
                let spread = spreads.at(Position { spine, page: 0 }).unwrap();
                assert_eq!(spread.last().spine + 1, expected_folio);
            }
        }
    }

    #[test]
    fn rtl_spreads_survive_opening_and_resizing_on_either_leaf() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/manga-rtl.epub");
        let mut book = Epub::open(&path).unwrap();
        let p = |spine| Position { spine, page: 0 };
        for order in [[0, 1, 2, 3, 4, 5], [1, 2, 0, 4, 5, 3], [5, 4, 3, 2, 1, 0]] {
            let mut plan = ComicSpreads::new(&book);
            let mut chapters: Vec<Option<Vec<Page>>> = (0..6).map(|_| None).collect();
            let mut observed = HashMap::new();
            for spine in order {
                let blocks = load_chapter(&mut book, spine).unwrap();
                let viewport = Rect {
                    x: 8.0,
                    y: 10.0,
                    width: 1008.0,
                    height: 600.0,
                };
                chapters[spine] = layout_image_pages(&blocks, ImagePageLayout::Single(viewport));
                plan.resolve(spine, &mut chapters, book.page_direction, |side| {
                    Some(match side {
                        PageSide::Center => viewport,
                        _ => Rect {
                            width: 496.0,
                            ..viewport
                        },
                    })
                });
                for (at, spread) in &plan.resolved {
                    if let Some(previous) = observed.insert(*at, spread.leaves(512.0)) {
                        assert_eq!(
                            previous,
                            spread.leaves(512.0),
                            "a later chapter changed a visible spread"
                        );
                    }
                }
            }
            for (left, right) in [(1, 0), (5, 4)] {
                for spine in [left, right] {
                    let spread = plan.at(p(spine)).unwrap();
                    assert_eq!(spread.first, p(right));
                    assert_eq!(spread.last(), p(left));
                    assert_eq!(
                        spread.leaves(512.0),
                        [Some((p(left), 0.0)), Some((p(right), 512.0))]
                    );
                    let rect = chapters[spine].as_ref().unwrap()[0].images[0].rect;
                    assert!((rect.x + rect.width / 2.0 - 256.0).abs() < 0.01);
                }
            }
            assert_eq!(
                plan.at(p(2)).unwrap().leaves(512.0),
                [None, Some((p(2), 512.0))]
            );
            assert!(plan.at(p(3)).unwrap().centered());
            assert!(chapters[3].as_ref().unwrap()[0].images[0].rect.width > 512.0);
        }
    }
}
