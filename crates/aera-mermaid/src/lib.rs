//! Mermaid diagram rendering, SVG post-processing, and GPUI raster caching for Aera.

mod cache;
mod postprocess;
mod render;
mod theme;
mod zoom;

use anyhow::Result;
use gpui::SvgRenderer;

pub use cache::{
    CachedMermaidEntry, MermaidCache, MermaidDiagramKey, MermaidRenderStatus, mermaid_base_size,
};
pub use merman::OperationControl;
pub use render::{is_supported_diagram_type, parse_mermaid_info};
pub use theme::{AccentColor, MermaidTheme, text_color_for_background};
pub use zoom::{
    AnchoredZoomY, MERMAID_MAX_ZOOM, MERMAID_MIN_ZOOM, MERMAID_ZOOM_SNAP_CLICK,
    MERMAID_ZOOM_SNAP_GESTURE, MERMAID_ZOOM_STEP, anchored_scroll_offset_x_for_zoom,
    apply_anchored_scroll_x_for_zoom, mermaid_zoom_label, mermaid_zoom_percent,
    sanitize_mermaid_zoom, solve_anchored_scroll_x_for_zoom, solve_anchored_y_for_zoom,
    step_mermaid_zoom, zoom_factor_from_pinch, zoom_factor_from_scroll_pixels,
};

/// Renders a Mermaid diagram string into a themed, `resvg`-compatible SVG string.
pub fn render_to_svg(
    source: &str,
    theme: &MermaidTheme,
    svg_renderer: &SvgRenderer,
    control: Option<&OperationControl>,
) -> Result<String> {
    let owned_control;
    let control = if let Some(ctrl) = control {
        ctrl
    } else {
        owned_control = OperationControl::new();
        &owned_control
    };
    let svg = render::render_mermaid(source, theme, svg_renderer, control)?;
    postprocess::postprocess(&svg, theme)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::SvgRenderer;

    use super::*;

    fn svg_renderer() -> SvgRenderer {
        SvgRenderer::new(
            Arc::new(()),
            Arc::new(gpui::TextSystem::new(Arc::new(gpui::NoopTextSystem))),
        )
    }

    #[test]
    fn parses_mermaid_info_and_supported_headers() {
        assert_eq!(parse_mermaid_info("mermaid"), Some(100));
        assert_eq!(parse_mermaid_info("Mermaid 150"), Some(150));
        assert_eq!(parse_mermaid_info("mermaid 999"), Some(500));
        assert_eq!(parse_mermaid_info("mermaid 1"), Some(10));
        assert_eq!(parse_mermaid_info("rust"), None);

        assert!(is_supported_diagram_type("flowchart TD\n  A --> B"));
        assert!(is_supported_diagram_type(
            "%% comment\nsequenceDiagram\n  A->>B: hi"
        ));
        assert!(!is_supported_diagram_type("sankey-beta\n  a,b,1"));
    }

    #[test]
    fn renders_all_core_diagram_types_and_rasterizes_via_gpui() {
        let samples = [
            "flowchart LR\n  A[Start] --> B{Ready?}\n  B -->|yes| C[Ship]",
            "sequenceDiagram\n  Alice->>Bob: Ping\n  Bob-->>Alice: Pong",
            "classDiagram\n  class Animal {\n    +String name\n    +speak()\n  }",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running: start",
            "erDiagram\n  USER ||--o{ ORDER : places",
            "pie title Pets\n  \"Cats\" : 60\n  \"Dogs\" : 40",
            "gitGraph\n  commit\n  branch feat\n  commit\n  checkout main\n  merge feat",
            "mindmap\n  root((Aera))\n    Chat\n    Preview",
        ];

        let renderer = svg_renderer();
        let theme = MermaidTheme::default();
        for sample in samples {
            let svg = render_to_svg(sample, &theme, &renderer, None)
                .unwrap_or_else(|e| panic!("failed to render `{sample}`: {e:#}"));
            assert!(
                !svg.contains("<foreignObject"),
                "unstripped foreignObject in {svg}"
            );
            let parsed = renderer
                .parse_svg(svg.as_bytes())
                .unwrap_or_else(|e| panic!("usvg parse failed for `{sample}`: {e}"));
            let image = renderer
                .render_parsed(&parsed, 1.0)
                .unwrap_or_else(|e| panic!("resvg raster failed for `{sample}`: {e}\n{svg}"));
            assert!(image.size(0).width.0 > 0);
            assert!(image.size(0).height.0 > 0);
        }
    }

    #[test]
    fn er_multibyte_and_cyclic_subgraphs_do_not_panic() {
        let renderer = svg_renderer();
        let theme = MermaidTheme::default();
        let _ = render_to_svg(
            "erDiagram\n顧客 {\n  文字列 名前\n}",
            &theme,
            &renderer,
            None,
        );
        let cyclic = "flowchart TD\n  subgraph A\n    B\n  end\n  subgraph B\n    A\n  end";
        let _ = render_to_svg(cyclic, &theme, &renderer, None);
    }

    #[test]
    fn oversized_label_triggers_budget_error_and_cancels() {
        let renderer = svg_renderer();
        let theme = MermaidTheme::default();
        let source = format!(
            "flowchart TD\nA[\"{}{}\"]",
            "\u{200b}\u{200c}".repeat(20_000),
            "M ".repeat(100)
        );
        let err = render_to_svg(&source, &theme, &renderer, None)
            .expect_err("oversized diagram should fail");
        assert!(err.to_string().contains("too much text"), "got: {err}");
    }
}
