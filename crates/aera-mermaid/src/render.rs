use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context as _, Result, anyhow};
use gpui::{SvgRenderer, SvgTextFont};
use merman::svg::{
    DeterministicTextMeasurer, MeasurementProfileId, TextMeasurementPolicy, TextMeasurementProfile,
    TextMeasurementProfileIdentity, TextStyle,
};

use crate::theme::{MermaidTheme, css_color};

const MEASUREMENT_BUDGET: usize = 2 << 20;

/// Parses a fenced code-block info string for `mermaid` and an optional percentage scale (10..=500).
pub fn parse_mermaid_info(info: &str) -> Option<u32> {
    let mut parts = info.split_whitespace();
    if !parts.next()?.eq_ignore_ascii_case("mermaid") {
        return None;
    }

    Some(
        parts
            .next()
            .and_then(|scale| scale.parse::<u32>().ok())
            .unwrap_or(100)
            .clamp(10, 500),
    )
}

/// Returns `true` if `source` starts with a Mermaid diagram type that has full theme/CSS support.
pub fn is_supported_diagram_type(source: &str) -> bool {
    const SUPPORTED_PREFIXES: &[&str] = &[
        "flowchart",
        "graph",
        "sequenceDiagram",
        "classDiagram",
        "stateDiagram",
        "stateDiagram-v2",
        "erDiagram",
        "gantt",
        "pie",
        "gitGraph",
        "mindmap",
        "timeline",
        "quadrantChart",
        "xychart-beta",
        "journey",
    ];
    let trimmed = source.trim_start();
    let after_comments = skip_leading_comments(trimmed);
    let first_token = after_comments
        .split(char::is_whitespace)
        .next()
        .unwrap_or("");
    SUPPORTED_PREFIXES
        .iter()
        .any(|prefix| first_token.eq_ignore_ascii_case(prefix))
}

fn skip_leading_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("%%") {
            if let Some(end) = rest.find('\n') {
                s = &rest[end + 1..];
                continue;
            }
            return "";
        }
        return s;
    }
}

pub(super) fn render_mermaid(
    source: &str,
    theme: &MermaidTheme,
    svg_renderer: &SvgRenderer,
    control: &merman::OperationControl,
) -> Result<String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let diagram_id = format!("merman-{id}");

    let edge_label_background = css_color(theme.edge_label_background);
    let pipeline = merman::svg::SvgPipeline::resvg_safe()
        .with_postprocessor(
            merman::svg::ScopedCssPostprocessor::new(format!(
                "span.edgeLabel.edgeLabel {{ background: {edge_label_background}; }}"
            ))
            .with_existing_style_merge(),
        )
        .with_postprocessor(merman::svg::CssOverridePostprocessor::strip_existing_important());

    let label_measurer = Arc::new(LabelMeasurer {
        svg_renderer: svg_renderer.clone(),
        font_family: theme.font_family.clone(),
        measurements: Mutex::new(Measurements {
            buckets: HashMap::new(),
            remaining_budget: MEASUREMENT_BUDGET,
        }),
        error: OnceLock::new(),
        control: control.clone(),
    });
    let text_measurer = DeterministicTextMeasurer::default().with_width_callback({
        let label_measurer = label_measurer.clone();
        move |text, style| label_measurer.width(text, style)
    });
    let measurement_profile = TextMeasurementProfile::new(
        TextMeasurementProfileIdentity::new(MeasurementProfileId::new("aera.svg-renderer")?, "1")?,
        text_measurer,
    );
    let request = merman::SvgRequest {
        environment: merman::SvgEnvironment::deterministic()
            .with_text_measurement_policy(TextMeasurementPolicy::uniform(measurement_profile)),
        options: merman::svg::SvgRenderOptions {
            diagram_id: Some(diagram_id),
            ..merman::svg::SvgRenderOptions::default()
        },
        pipeline: Some(pipeline),
        ..merman::SvgRequest::default()
    };

    let output = merman::Renderer::new()
        .with_engine(merman::Engine::new().with_site_config(to_merman_config(theme)?))
        .render(merman::RenderRequest::svg(source, control.clone(), request));
    if let Some(error) = label_measurer.error.get() {
        return Err(anyhow!("failed to measure mermaid text: {error}"));
    }
    let merman::RenderOutput::Svg(Some(svg)) = output.context("merman render failed")? else {
        return Err(anyhow!("merman returned no SVG for the given input"));
    };
    let (svg, _) = svg.into_parts();

    Ok(svg)
}

struct MeasureEntry {
    text: Box<str>,
    font_size_bits: u64,
    weight: Option<Box<str>>,
    style: Option<Box<str>>,
    width: f64,
}

struct Measurements {
    buckets: HashMap<u64, Vec<MeasureEntry>>,
    remaining_budget: usize,
}

struct LabelMeasurer {
    svg_renderer: SvgRenderer,
    font_family: String,
    measurements: Mutex<Measurements>,
    error: OnceLock<String>,
    control: merman::OperationControl,
}

fn hash_measure_key(
    text: &str,
    font_size_bits: u64,
    weight: Option<&str>,
    style: Option<&str>,
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    font_size_bits.hash(&mut h);
    weight.hash(&mut h);
    style.hash(&mut h);
    h.finish()
}

impl LabelMeasurer {
    fn width(&self, text: &str, style: &TextStyle) -> f64 {
        if self.error.get().is_some() {
            return 0.0;
        }
        let font_size_bits = style.font_size.to_bits();
        let weight_ref = style.font_weight.as_deref();
        let style_ref = style.font_style.as_deref();
        let key_hash = hash_measure_key(text, font_size_bits, weight_ref, style_ref);

        let mut measurements = self
            .measurements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(bucket) = measurements.buckets.get(&key_hash)
            && let Some(hit) = bucket.iter().find(|entry| {
                entry.font_size_bits == font_size_bits
                    && entry.text.as_ref() == text
                    && entry.weight.as_deref() == weight_ref
                    && entry.style.as_deref() == style_ref
            })
        {
            return hit.width;
        }

        let Some(remaining_budget) = measurements
            .remaining_budget
            .checked_sub(measurement_cost(text))
        else {
            return self.fail("the diagram has too much text".to_string());
        };
        measurements.remaining_budget = remaining_budget;

        let font = SvgTextFont {
            family: &self.font_family,
            size: style.font_size as f32,
            weight: weight_ref.unwrap_or("normal"),
            style: style_ref.unwrap_or("normal"),
        };
        let width = match self.svg_renderer.measure_text_width(text, &font) {
            Ok(width) => f64::from(width),
            Err(error) => return self.fail(error.to_string()),
        };

        measurements
            .buckets
            .entry(key_hash)
            .or_default()
            .push(MeasureEntry {
                text: text.into(),
                font_size_bits,
                weight: weight_ref.map(Into::into),
                style: style_ref.map(Into::into),
                width,
            });
        width
    }

    fn fail(&self, error: String) -> f64 {
        let _ = self.error.get_or_init(|| error);
        self.control.cancel();
        0.0
    }
}

fn measurement_cost(text: &str) -> usize {
    let len = text.len();
    64 + len + len.saturating_mul(len) / 4096
}

fn to_merman_config(theme: &MermaidTheme) -> Result<merman::MermaidConfig> {
    let primary = css_color(theme.primary_color);
    let primary_text = css_color(theme.primary_text_color);
    let primary_border = css_color(theme.primary_border_color);
    let line = css_color(theme.line_color);
    let secondary = css_color(theme.secondary_color);
    let tertiary = css_color(theme.tertiary_color);
    let background = css_color(theme.background);
    let cluster_bg = css_color(theme.cluster_background);
    let cluster_border = css_color(theme.cluster_border);
    let edge_label_bg = css_color(theme.edge_label_background);
    let text = css_color(theme.text_color);
    let note_bg = css_color(theme.note_background);
    let note_border = css_color(theme.note_border);
    let actor_bg = css_color(theme.actor_background);
    let actor_border = css_color(theme.actor_border);
    let activation_bg = css_color(theme.activation_background);
    let activation_border = css_color(theme.activation_border);
    let er_odd = css_color(theme.er_attr_bg_odd);
    let er_even = css_color(theme.er_attr_bg_even);
    let git: [String; 8] = theme.git_branch_colors.map(css_color);
    let git_lbl: [String; 8] = theme.git_branch_label_colors.map(css_color);

    let pairs: [(&str, &str); 54] = [
        ("primaryColor", &primary),
        ("primaryTextColor", &primary_text),
        ("primaryBorderColor", &primary_border),
        ("lineColor", &line),
        ("secondaryColor", &secondary),
        ("secondaryTextColor", &text),
        ("tertiaryColor", &tertiary),
        ("tertiaryTextColor", &text),
        ("background", &background),
        ("mainBkg", &primary),
        ("nodeBorder", &primary_border),
        ("nodeTextColor", &primary_text),
        ("clusterBkg", &cluster_bg),
        ("clusterBorder", &cluster_border),
        ("titleColor", &text),
        ("edgeLabelBackground", &edge_label_bg),
        ("textColor", &text),
        ("fontFamily", &theme.font_family),
        ("noteBkgColor", &note_bg),
        ("noteBorderColor", &note_border),
        ("noteTextColor", &text),
        ("actorBkg", &actor_bg),
        ("actorBorder", &actor_border),
        ("actorTextColor", &primary_text),
        ("labelTextColor", &text),
        ("loopTextColor", &text),
        ("signalColor", &text),
        ("signalTextColor", &text),
        ("activationBkgColor", &activation_bg),
        ("activationBorderColor", &activation_border),
        ("classText", &text),
        ("labelColor", &primary_text),
        ("attributeBackgroundColorOdd", &er_odd),
        ("attributeBackgroundColorEven", &er_even),
        ("pieTitleTextColor", &text),
        ("pieSectionTextColor", &text),
        ("pieLegendTextColor", &text),
        ("pieStrokeColor", &primary_border),
        ("pieOuterStrokeColor", &primary_border),
        ("quadrant1Fill", &primary),
        ("quadrant2Fill", &primary),
        ("quadrant3Fill", &primary),
        ("quadrant4Fill", &primary),
        ("quadrant1TextFill", &text),
        ("quadrant2TextFill", &text),
        ("quadrant3TextFill", &text),
        ("quadrant4TextFill", &text),
        ("quadrantPointFill", &line),
        ("quadrantPointTextFill", &text),
        ("quadrantTitleFill", &text),
        ("quadrantXAxisTextFill", &text),
        ("quadrantYAxisTextFill", &text),
        ("quadrantExternalBorderStrokeFill", &primary_border),
        ("quadrantInternalBorderStrokeFill", &primary_border),
    ];

    let mut theme_vars = serde_json::Map::with_capacity(pairs.len() + 24);
    for (key, value) in pairs {
        theme_vars.insert(key.to_owned(), serde_json::Value::String(value.to_owned()));
    }
    for (((i, color), label), pie_number) in git.iter().enumerate().zip(&git_lbl).zip(1..) {
        theme_vars.insert(
            format!("cScale{i}"),
            serde_json::Value::String(color.clone()),
        );
        theme_vars.insert(
            format!("cScaleLabel{i}"),
            serde_json::Value::String(label.clone()),
        );
        theme_vars.insert(
            format!("pie{pie_number}"),
            serde_json::Value::String(color.clone()),
        );
    }

    let mut secure_keys = merman::generated::default_site_config()
        .as_value()
        .get("secure")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .context("merman has no default secure keys")?;
    secure_keys.extend(["themeVariables", "fontSize"].map(serde_json::Value::from));

    Ok(merman::MermaidConfig::from_value(serde_json::json!({
        "theme": "base",
        "look": "classic",
        "secure": secure_keys,
        "darkMode": theme.dark_mode,
        "fontFamily": theme.font_family,
        "htmlLabels": true,
        "flowchart": {
            "htmlLabels": true,
            "padding": 16,
            "wrappingWidth": 200,
            "minNodeWidth": 0,
        },
        "state": {
            "wrappingWidth": 200,
            "minNodeWidth": 0,
        },
        "themeVariables": serde_json::Value::Object(theme_vars),
    })))
}
