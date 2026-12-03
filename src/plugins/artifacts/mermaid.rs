//! Mermaid fences in a Markdown artifact, drawn as SVG.
//!
//! The host collects each fence's source from the same parser the NSH view
//! reads with, then merman lays the diagram out on a background thread. The
//! view only shows the result, so the read-only NSH tree never needs a
//! renderer of its own.

use std::collections::HashSet;

use gpui::{Hsla, Rgba};
use merman::svg::{
    HostTheme, HostThemeAppearance, Presentation, RootBackgroundPostprocessor, SvgPipeline,
    ThemeRole,
};
use merman::{OperationControl, RenderOutput, RenderRequest, Renderer, SvgRequest};
use nsh_base::text_view::{Block, MarkdownExtension, Parser};

use crate::theme::KumuTheme;

/// Every fenced `mermaid` block in `markdown`, in order, without duplicates.
pub(super) fn sources(markdown: &str) -> Vec<String> {
    let parser = Parser::new().extension(MarkdownExtension::language("mermaid", "mermaid"));
    let document = parser.markdown(markdown);
    let mut found = Vec::new();
    collect_blocks(&document.blocks, &mut found);
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter(|source| seen.insert(source.clone()))
        .collect()
}

fn collect_blocks(blocks: &[Block], found: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Custom(node) if node.name == "mermaid" => found.push(node.text.clone()),
            Block::Blockquote { children, .. } | Block::Details { children, .. } => {
                collect_blocks(children, found)
            }
            Block::List { items, .. } => {
                for item in items {
                    collect_blocks(&item.children, found);
                }
            }
            _ => {}
        }
    }
}

/// A rendered diagram: its SVG and the viewBox it asks to be laid out at.
#[derive(Clone, Debug)]
pub(super) struct Diagram {
    pub(super) svg: String,
    pub(super) width: f32,
    pub(super) height: f32,
}

/// The app theme as merman's semantic roles.
#[derive(Clone)]
pub(super) struct ThemeSpec {
    dark: bool,
    roles: Vec<(ThemeRole, String)>,
    series: Vec<String>,
}

impl ThemeSpec {
    pub(super) fn from_theme(theme: &KumuTheme) -> Self {
        let colors = &theme.colors;
        let roles = [
            (ThemeRole::Canvas, colors.background),
            (ThemeRole::Surface, colors.muted),
            (ThemeRole::SurfaceAlt, colors.secondary),
            (ThemeRole::SurfaceMuted, colors.accent),
            (ThemeRole::Text, colors.foreground),
            (ThemeRole::SubtleText, colors.muted_foreground),
            (ThemeRole::Border, colors.border),
            (ThemeRole::Line, colors.muted_foreground),
            (ThemeRole::EdgeLabelBackground, colors.background),
            (ThemeRole::ClusterBackground, colors.muted.opacity(0.5)),
            (ThemeRole::ClusterBorder, colors.border),
            (ThemeRole::NoteBackground, colors.secondary),
            (ThemeRole::NoteBorder, colors.border),
            (ThemeRole::NoteText, colors.foreground),
            (ThemeRole::ActorBackground, colors.muted),
            (ThemeRole::ActorBorder, colors.border),
            (ThemeRole::ActorText, colors.foreground),
            (ThemeRole::ActivationBackground, colors.secondary),
            (ThemeRole::ActivationBorder, colors.border),
            (ThemeRole::Error, colors.danger),
            (ThemeRole::Warning, colors.warning),
            (ThemeRole::Success, colors.success),
        ];
        let series = [
            colors.blue,
            colors.green,
            colors.yellow,
            colors.magenta,
            colors.cyan,
        ];
        Self {
            dark: theme.mode.is_dark(),
            roles: roles
                .into_iter()
                .map(|(role, color)| (role, css_color(color)))
                .collect(),
            series: series.into_iter().map(css_color).collect(),
        }
    }

    fn host_theme(&self) -> Option<HostTheme> {
        let appearance = if self.dark {
            HostThemeAppearance::Dark
        } else {
            HostThemeAppearance::Light
        };
        // GPUI's SVG renderer resolves a family fontdb does not know to the
        // system sans-serif, so `system-ui` lands on the UI font rather than
        // Mermaid's default Trebuchet, which macOS does ship.
        let mut theme = HostTheme::new()
            .with_appearance(appearance)
            .try_with_font_family("system-ui, sans-serif")
            .ok()?;
        for (role, color) in &self.roles {
            theme = theme.try_with_role(*role, color.as_str()).ok()?;
        }
        theme.try_with_series_palette(&self.series).ok()
    }
}

pub(super) fn render_svg(source: &str, theme: &ThemeSpec) -> Option<Diagram> {
    let presentation = Presentation::new()
        .with_theme(theme.host_theme().or_else(|| {
            eprintln!("Mermaid theme validation failed");
            None
        })?)
        .resolve();
    let renderer =
        Renderer::new().with_engine(presentation.materialize_engine(merman::Engine::new()));
    let request = SvgRequest {
        // merman paints the root white through `background-color`, which usvg
        // honours; the sheet's own background shows through instead.
        pipeline: Some(
            SvgPipeline::resvg_safe()
                .with_postprocessor(RootBackgroundPostprocessor::new("transparent")),
        ),
        presentation: presentation.render_policy(),
        ..Default::default()
    };
    match renderer.render(RenderRequest::svg(source, OperationControl::new(), request)) {
        Ok(RenderOutput::Svg(Some(svg))) => {
            let svg = svg.into_parts().0;
            let (width, height) = dimensions(&svg)?;
            Some(Diagram { svg, width, height })
        }
        Err(error) => {
            eprintln!("Mermaid SVG rendering failed: {error}");
            None
        }
        _ => {
            eprintln!("Mermaid renderer returned no SVG");
            None
        }
    }
}

/// The diagram's natural size: merman writes `width="100%"` on the root and
/// the real size in `viewBox`, which the sheet uses to size the SVG.
fn dimensions(svg: &str) -> Option<(f32, f32)> {
    let start = svg.find("viewBox=\"")? + "viewBox=\"".len();
    let end = start + svg[start..].find('"')?;
    let mut parts = svg[start..end]
        .split([' ', ','])
        .filter(|part| !part.is_empty());
    let _min_x = parts.next()?.parse::<f32>().ok()?;
    let _min_y = parts.next()?.parse::<f32>().ok()?;
    let width = parts.next()?.parse::<f32>().ok()?;
    let height = parts.next()?.parse::<f32>().ok()?;
    (width > 0.0 && height > 0.0).then_some((width, height))
}

fn css_color(color: Hsla) -> String {
    let Rgba { r, g, b, a } = color.to_rgb();
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "rgba({}, {}, {}, {a:.3})",
        channel(r),
        channel(g),
        channel(b)
    )
}

#[cfg(test)]
mod tests {
    use super::{ThemeSpec, render_svg, sources};
    use crate::theme::KumuTheme;

    #[test]
    fn collects_mermaid_fences_only() {
        let markdown = "```mermaid\nflowchart TD\n  A-->B\n```\n\n```rust\nfn main() {}\n```\n";
        assert_eq!(sources(markdown), vec!["flowchart TD\n  A-->B"]);
    }

    #[test]
    fn collects_tilde_fences() {
        assert_eq!(
            sources("~~~mermaid\nflowchart TD\n  A-->B\n~~~\n"),
            vec!["flowchart TD\n  A-->B"]
        );
    }

    #[test]
    fn an_unclosed_fence_still_yields_its_source() {
        assert_eq!(
            sources("```mermaid\nflowchart TD\n  A-->B"),
            vec!["flowchart TD\n  A-->B"]
        );
    }

    #[test]
    fn a_flowchart_renders_as_svg() {
        let theme = ThemeSpec::from_theme(&KumuTheme::load_bundled());
        let diagram = render_svg("flowchart TD\n  A-->B", &theme).expect("svg");
        assert!(diagram.svg.contains("<svg"));
        assert!(diagram.width > 0.0);
        assert!(diagram.height > 0.0);
    }

    #[test]
    fn a_flowchart_labels_rasterize_in_the_theme_text_color() {
        let kumu = KumuTheme::load_bundled();
        let theme = ThemeSpec::from_theme(&kumu);
        let diagram = render_svg("flowchart TD\n  A[开始] --> B[结束]", &theme).expect("svg");
        let raster = nsh_core::svg::rasterize(diagram.svg.as_bytes(), 800).expect("raster");
        let text = kumu.colors.foreground.to_rgb();
        let near = |channel: u8, expected: f32| (channel as f32 - expected * 255.0).abs() <= 16.0;
        let text_pixels = raster
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| {
                pixel[3] >= 250
                    && near(pixel[0], text.r)
                    && near(pixel[1], text.g)
                    && near(pixel[2], text.b)
            })
            .count();
        assert!(
            text_pixels > 50,
            "the labels must rasterize, text-colored pixels: {text_pixels}"
        );
    }
}
