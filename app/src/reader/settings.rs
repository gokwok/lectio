use gpui::{Context, IntoElement, div};

use super::Reader;

impl Reader {
    pub(super) fn render_settings(
        &self,
        _presence: f32,
        _width: f32,
        _height: f32,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
    }
}
