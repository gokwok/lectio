use std::rc::Rc;

use gpui::{Bounds, Pixels, bounds, point, px, size};
use lectio_core::flow::Locator;
use lectio_core::typeset::Page;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::native::comic::{ComicPage, StripState, Thumbnails};

use super::Reader;

pub(super) struct Navigation {
    generation: usize,
    pages: Rc<[ComicPage]>,
    thumbnails: Rc<Thumbnails>,
}

impl Reader {
    pub(super) fn comic_strip_layout(&self, total: usize) -> (Bounds<Pixels>, f32) {
        let safe = self.layout_key.as_ref().map(|key| key.safe);
        let inset_left = safe.map_or(0.0, |safe| f32::from(safe.left));
        let inset_right = safe.map_or(0.0, |safe| f32::from(safe.right));
        let bottom = safe.map_or(28.0, |safe| (f32::from(safe.bottom) - 6.0).max(20.0));
        let available = self.page_width - inset_left - inset_right;
        let width = (available - 56.0)
            .clamp(1.0, 620.0)
            .min(68.0 + total.saturating_sub(1) as f32 * 32.0);
        let x = inset_left + (available - width) * 0.5;
        let frame = bounds(
            point(px(x), px(self.page_height - bottom - 48.0)),
            size(px(width), px(48.0)),
        );
        (frame, 34.0_f32.min(width * 0.25))
    }

    fn comic_navigation(&mut self) -> Option<&Navigation> {
        if self.shown_generation != self.generation || !self.comic_page() {
            return None;
        }
        if self
            .comic_navigation
            .as_ref()
            .is_none_or(|index| index.generation != self.generation)
        {
            if self.chapters.iter().any(Option::is_none) {
                return None;
            }
            let mut entries = Vec::with_capacity(self.total_pages()?);
            for (spine, starts) in self.folios.iter().enumerate() {
                let pages = self.pages(spine)?;
                for &char_offset in starts.as_ref()? {
                    let page = &pages[Page::index_at(pages, char_offset)];
                    let (href, aspect) = match page.images.as_slice() {
                        [image] if page.image_only => (
                            Some(image.href.clone()),
                            f64::from(image.rect.width / image.rect.height),
                        ),
                        _ => (None, 2.0 / 3.0),
                    };
                    entries.push(ComicPage {
                        locator: Locator {
                            spine_index: spine,
                            char_offset,
                        },
                        href,
                        aspect,
                    });
                }
            }
            let thumbnails = self.comic_navigation.as_ref().map_or_else(
                || Rc::new(Thumbnails::new(self.epub.clone())),
                |index| index.thumbnails.clone(),
            );
            self.comic_navigation = Some(Navigation {
                generation: self.generation,
                pages: Rc::from(entries),
                thumbnails,
            });
        }
        self.comic_navigation.as_ref()
    }

    pub(super) fn sync_comic_strip(&mut self, opacity: f32, position: Option<(usize, usize)>) {
        let Some((current, total)) = position.filter(|&(_, total)| total > 1) else {
            crate::native::comic_strip(None);
            return;
        };
        let (area, inset) = self.comic_strip_layout(total);
        let preview = self.scrub_page.map(|page| page - 1);
        let rtl = !self.forward_at_right();
        crate::native::comic_strip(self.comic_navigation().map(|index| StripState {
            thumbnails: &index.thumbnails,
            pages: &index.pages,
            current: current - 1,
            preview,
            rtl,
            frame: CGRect::new(
                CGPoint::new(f64::from(area.origin.x), f64::from(area.origin.y)),
                CGSize::new(f64::from(area.size.width), f64::from(area.size.height)),
            ),
            inset: f64::from(inset),
            opacity,
        }));
    }

    pub(super) fn open_comic_pages(&mut self) -> bool {
        let current = self
            .page_number(self.reading_at())
            .map_or(0, |page| page - 1);
        let rtl = !self.forward_at_right();
        let bookmarks = self
            .bookmarks
            .iter()
            .filter_map(|bookmark| self.page_number(bookmark.locator).map(|page| page - 1))
            .collect();
        self.comic_navigation().is_some_and(|index| {
            crate::native::comic::open(
                index.thumbnails.clone(),
                index.pages.clone(),
                current,
                bookmarks,
                rtl,
            )
        })
    }
}
