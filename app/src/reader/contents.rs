use gpui::{Context, IntoElement, div};

use super::Reader;

impl Reader {
    pub(super) fn render_contents(
        &self,
        _presence: f32,
        _width: f32,
        _height: f32,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
    }
}
