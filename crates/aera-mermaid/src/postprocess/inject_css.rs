use std::collections::VecDeque;
use std::fmt::Write as _;

use anyhow::Result;
use quick_xml::events::{BytesText, Event};

use crate::theme::{MermaidTheme, css_color, text_color_for_background};

const MINDMAP_SECTION_SELECTORS: [&str; 11] = [
    ".section-0",
    ".section-1",
    ".section-2",
    ".section-3",
    ".section-4",
    ".section-5",
    ".section-6",
    ".section-7",
    ".section-8",
    ".section-9",
    ".section-10",
];

const ACCENT_FILL_OPACITY: f32 = 0.15;

struct InjectCss<'a, I> {
    inner: I,
    injected_css: String,
    in_style: bool,
    injected: bool,
    pending: VecDeque<Event<'a>>,
}

impl<'a, I: Iterator<Item = Result<Event<'a>>>> Iterator for InjectCss<'a, I> {
    type Item = Result<Event<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(event) = self.pending.pop_front() {
            return Some(Ok(event));
        }

        let event = match self.inner.next()? {
            Ok(ev) => ev,
            Err(e) => return Some(Err(e)),
        };

        match &event {
            Event::Start(e) if e.name().as_ref() == b"style" => {
                self.in_style = true;
                return Some(Ok(event));
            }
            Event::End(e) if e.name().as_ref() == b"style" => {
                self.in_style = false;
                if !self.injected {
                    self.injected = true;
                    self.pending
                        .push_back(Event::Text(BytesText::from_escaped(std::mem::take(
                            &mut self.injected_css,
                        ))));
                    self.pending.push_back(event);
                    return self.pending.pop_front().map(Ok);
                }
                return Some(Ok(event));
            }
            Event::Text(text) if self.in_style => {
                self.injected = true;
                let existing = match std::str::from_utf8(text.as_ref()) {
                    Ok(s) => s,
                    Err(e) => return Some(Err(e.into())),
                };
                let mut combined = String::with_capacity(existing.len() + self.injected_css.len());
                combined.push_str(existing);
                combined.push_str(&self.injected_css);
                return Some(Ok(Event::Text(BytesText::from_escaped(combined))));
            }
            _ => {}
        }

        Some(Ok(event))
    }
}

pub(super) fn process<'a>(
    events: impl Iterator<Item = Result<Event<'a>>>,
    theme: &MermaidTheme,
    svg_id: &str,
) -> impl Iterator<Item = Result<Event<'a>>> {
    let injected_css = build_injected_css(theme, svg_id);
    InjectCss {
        inner: events,
        injected_css,
        in_style: false,
        injected: false,
        pending: VecDeque::new(),
    }
}

fn write_mindmap_section_css(css: &mut String, theme: &MermaidTheme) {
    let colors: [String; 8] = theme.git_branch_colors.map(css_color);
    let fills: [String; 8] = theme.git_branch_colors.map(|c| {
        css_color(blend_over_background(
            c,
            theme.background,
            ACCENT_FILL_OPACITY,
        ))
    });
    let text = css_color(theme.text_color);

    let emit = |css: &mut String, selector: &str, color: &str, fill: &str, txt: &str| {
        let section_index = selector
            .trim_start_matches(".section-root.section-")
            .trim_start_matches(".section-");
        let _ = writeln!(
            css,
            "{selector} rect, {selector} path, {selector} circle, {selector} polygon {{ fill: {fill} !important; stroke: {color} !important; }}\n\
             {selector} text, {selector} span, text{selector}, tspan{selector} {{ fill: {txt} !important; color: {txt} !important; }}\n\
             {selector} foreignObject div, {selector} foreignObject span, {selector} foreignObject p {{ color: {txt} !important; }}\n\
             .section-edge{section_index} {{ stroke: {color} !important; }}"
        );
    };

    emit(
        css,
        ".section-root.section--1",
        &colors[0],
        &fills[0],
        &text,
    );
    emit(css, ".section--1", &colors[1], &fills[1], &text);
    for (i, selector) in MINDMAP_SECTION_SELECTORS.iter().enumerate() {
        let ci = 2 + (i % 6);
        emit(css, selector, &colors[ci], &fills[ci], &text);
    }
}

fn write_git_branch_css(css: &mut String, theme: &MermaidTheme) {
    let text = css_color(theme.text_color);
    for (i, &branch_color) in theme.git_branch_colors.iter().enumerate() {
        let c = css_color(branch_color);
        let label_fill = css_color(blend_over_background(
            branch_color,
            theme.background,
            ACCENT_FILL_OPACITY,
        ));
        let _ = writeln!(
            css,
            ".commit{i} {{ stroke: {c}; fill: {c}; }}\n\
             .arrow{i} {{ stroke: {c}; }}\n\
             .label{i} {{ fill: {label_fill}; stroke: {c}; }}\n\
             .branch-label{i} {{ fill: {text}; }}"
        );
    }
}

fn adjust_lightness(color: &mut gpui::Hsla, dark_mode: bool) {
    if dark_mode {
        color.l = (color.l * 0.7).max(0.0);
    } else {
        color.l = (color.l * 1.3).min(1.0);
    }
}

fn blend_over_background(
    foreground: gpui::Hsla,
    background: gpui::Hsla,
    opacity: f32,
) -> gpui::Hsla {
    let fg = gpui::Rgba::from(foreground);
    let bg = gpui::Rgba::from(background);
    gpui::Hsla::from(gpui::Rgba {
        r: fg.r * opacity + bg.r * (1.0 - opacity),
        g: fg.g * opacity + bg.g * (1.0 - opacity),
        b: fg.b * opacity + bg.b * (1.0 - opacity),
        a: 1.0,
    })
}

fn write_accent_css(css: &mut String, theme: &MermaidTheme) {
    let text = css_color(theme.text_color);
    for (i, accent) in theme.accent_colors.iter().enumerate() {
        let stroke = css_color(accent.foreground);
        let fill = css_color(blend_over_background(
            accent.background,
            theme.background,
            ACCENT_FILL_OPACITY,
        ));
        let _ = writeln!(
            css,
            ".aera-accent-{i} rect, .aera-accent-{i} path, .aera-accent-{i} circle, .aera-accent-{i} polygon, .aera-accent-{i} ellipse, rect.aera-accent-{i}, path.aera-accent-{i}, circle.aera-accent-{i}, polygon.aera-accent-{i}, ellipse.aera-accent-{i} {{ fill: {fill} !important; stroke: {stroke} !important; }}\n\
             .aera-accent-{i} text, .aera-accent-{i} tspan, text.aera-accent-{i}, tspan.aera-accent-{i} {{ fill: {text} !important; }}"
        );
    }
}

fn write_chart_color_css(css: &mut String, theme: &MermaidTheme) {
    for (i, &branch_color) in theme.git_branch_colors.iter().enumerate() {
        let color = css_color(branch_color);
        let _ = writeln!(
            css,
            "path.pieCircle.aera-chart-{i} {{ fill: {color} !important; }}\n\
             .plot rect.aera-chart-{i}, .legend rect.aera-chart-{i} {{ fill: {color} !important; stroke: {color} !important; }}\n\
             .plot path.aera-chart-{i} {{ stroke: {color} !important; }}"
        );
    }
}

fn write_timeline_css(css: &mut String, theme: &MermaidTheme) {
    let text = css_color(theme.text_color);
    for (i, &branch_color) in theme.git_branch_colors.iter().enumerate() {
        let c = css_color(branch_color);
        let fill = css_color(blend_over_background(
            branch_color,
            theme.background,
            ACCENT_FILL_OPACITY,
        ));
        let _ = writeln!(
            css,
            "rect.task-type-{i}, rect.section-type-{i} {{ fill: {fill} !important; stroke: {c} !important; }}"
        );
    }
    for (i, &branch_color) in theme.git_branch_colors.iter().take(4).enumerate() {
        let c = css_color(branch_color);
        let fill = css_color(blend_over_background(
            branch_color,
            theme.background,
            ACCENT_FILL_OPACITY,
        ));
        let _ = writeln!(
            css,
            ".section{i} {{ fill: {fill} !important; }}\n\
             .task{i} {{ fill: {fill} !important; stroke: {c} !important; }}\n\
             .taskText{i} {{ fill: {text} !important; }}\n\
             .taskTextOutside{i} {{ fill: {text} !important; }}"
        );
    }
}

fn should_scope_css_line(trimmed: &str) -> bool {
    !trimmed.is_empty()
        && (trimmed.starts_with('.')
            || trimmed.starts_with("foreignObject")
            || trimmed.starts_with("g.")
            || trimmed.starts_with("text")
            || trimmed.starts_with("tspan")
            || trimmed.starts_with("rect.")
            || trimmed.starts_with("path.")
            || trimmed.starts_with("defs")
            || trimmed.starts_with('#'))
}

fn scoped_selector_count(raw_css: &str) -> usize {
    raw_css.lines().fold(0, |count, line| {
        let trimmed = line.trim();
        if !should_scope_css_line(trimmed) {
            return count;
        }
        let Some((selectors, _)) = trimmed.split_once('{') else {
            return count;
        };
        count.saturating_add(selectors.split(',').count())
    })
}

fn scope_css(raw_css: &str, svg_id: &str) -> String {
    let scoped_selector_prefix_len = svg_id.len().saturating_add(2);
    let result_capacity = raw_css
        .len()
        .saturating_add(scoped_selector_count(raw_css).saturating_mul(scoped_selector_prefix_len));
    let mut result = String::with_capacity(result_capacity);
    for line in raw_css.lines() {
        let trimmed = line.trim();
        if should_scope_css_line(trimmed)
            && let Some(brace) = trimmed.find('{')
        {
            let (selectors, rest) = trimmed.split_at(brace);
            let mut first = true;
            for selector in selectors.split(',') {
                if !first {
                    result.push_str(", ");
                }
                first = false;
                let _ = write!(result, "#{svg_id} {}", selector.trim());
            }
            let _ = writeln!(result, "{rest}");
            continue;
        }
        let _ = writeln!(result, "{line}");
    }
    result
}

fn build_injected_css(theme: &MermaidTheme, svg_id: &str) -> String {
    let font = &theme.font_family;
    let text = css_color(theme.text_color);
    let line = css_color(theme.line_color);
    let primary = css_color(theme.primary_color);
    let border = css_color(theme.primary_border_color);
    let secondary = css_color(theme.secondary_color);
    let tertiary = css_color(theme.tertiary_color);
    let background = css_color(theme.background);
    let edge_label_bg = css_color(theme.edge_label_background);
    let actor_bg = css_color(theme.actor_background);
    let actor_border = css_color(theme.actor_border);
    let error_bg = {
        let mut c = theme.error_color;
        adjust_lightness(&mut c, theme.dark_mode);
        c
    };
    let error = css_color(error_bg);
    let error_text = css_color(text_color_for_background(error_bg));
    let warning_bg = {
        let mut c = theme.warning_color;
        adjust_lightness(&mut c, theme.dark_mode);
        c
    };
    let warning = css_color(warning_bg);
    let warning_text = css_color(text_color_for_background(warning_bg));
    let note_bg = css_color(theme.note_background);
    let note_border = css_color(theme.note_border);
    let er_odd = css_color(theme.er_attr_bg_odd);
    let er_even = css_color(theme.er_attr_bg_even);

    let mut raw_css = String::with_capacity(20_000);
    let _ = writeln!(
        raw_css,
        "text, tspan, foreignObject div, foreignObject span, foreignObject p {{ font-family: {font} !important; }}\n\
        foreignObject div, foreignObject span, foreignObject p {{ font-size: 16px; color: {text}; }}\n\
        .merman-foreignobject-fallback {{ font-weight: normal !important; letter-spacing: 0 !important; word-spacing: 0 !important; }}\n\
        defs svg {{ overflow: visible !important; }}\n\
        foreignObject p {{ margin: 0; }}\n\
        foreignObject {{ overflow: visible; }}\n\
        foreignObject div {{ max-width: none !important; }}\n\
        .label-group foreignObject {{ font-weight: bold; }}\n\
        .node rect, .node path {{ fill: {primary}; stroke: {border}; }}\n\
        .node polygon {{ fill: {primary}; stroke: {border}; }}\n\
        .label-container path {{ fill: {primary}; stroke: {border}; }}"
    );
    write_mindmap_section_css(&mut raw_css, theme);
    let _ = writeln!(
        raw_css,
        ".mindmap-node line, .timeline-node line {{ stroke: transparent !important; }}\n\
        g.stateGroup rect {{ fill: {primary} !important; stroke: {border} !important; }}\n\
        g.stateGroup text {{ fill: {text} !important; }}\n\
        g.stateGroup .state-title {{ fill: {text} !important; }}\n\
        .stateGroup .composit {{ fill: {background} !important; }}\n\
        .stateGroup .alt-composit {{ fill: {tertiary} !important; }}\n\
        .state-note {{ stroke: {note_border} !important; fill: {note_bg} !important; }}\n\
        .state-note text {{ fill: {text} !important; }}\n\
        .stateLabel .box {{ fill: {primary} !important; }}\n\
        .stateLabel text {{ fill: {text} !important; }}\n\
        .node circle.state-start {{ fill: {line} !important; stroke: {line} !important; }}\n\
        .node .fork-join {{ fill: {line} !important; stroke: {line} !important; }}\n\
        .node circle.state-end {{ fill: {border} !important; stroke: {background} !important; }}\n\
        .end-state-inner {{ fill: {background} !important; }}\n\
        .statediagram-cluster rect {{ fill: {primary} !important; stroke: {border} !important; }}\n\
        .statediagram-cluster.statediagram-cluster .inner {{ fill: {background} !important; }}\n\
        .statediagram-cluster.statediagram-cluster-alt .inner {{ fill: {tertiary} !important; }}\n\
        .statediagram-state rect.divider {{ fill: {tertiary} !important; }}\n\
        .statediagram-note rect {{ fill: {note_bg} !important; stroke: {note_border} !important; }}\n\
        .statediagram-note text {{ fill: {text} !important; }}\n\
        .statediagramTitleText {{ fill: {text} !important; }}\n\
        .transition {{ stroke: {line} !important; }}\n\
        .cluster-label, .nodeLabel {{ color: {text} !important; }}\n\
        defs #statediagram-barbEnd {{ fill: {line} !important; stroke: {line} !important; }}\n\
        #statediagram-barbEnd {{ fill: {line} !important; }}\n\
        .edgeLabel .label rect {{ fill: {edge_label_bg} !important; opacity: 1 !important; }}\n\
        .edgeLabel rect {{ fill: {edge_label_bg} !important; opacity: 1 !important; background-color: {edge_label_bg} !important; }}\n\
        .edgeLabel .label text {{ fill: {text} !important; }}\n\
        .edgeLabel p {{ background-color: {primary} !important; }}\n\
        .edgeLabel {{ background-color: {primary} !important; }}\n\
        .actor {{ stroke: {actor_border}; fill: {actor_bg}; }}\n\
        text.actor {{ text-anchor: middle; }}\n\
        text.actor>tspan {{ fill: {text} !important; stroke: none; }}\n\
        .labelText, .labelText>tspan {{ fill: {text} !important; }}\n\
        .actor-line {{ stroke: {actor_border} !important; fill: none !important; }}\n\
        .messageLine0 {{ stroke: {text} !important; }}\n\
        .messageLine1 {{ stroke: {text} !important; }}\n\
        #arrowhead path {{ fill: {text} !important; stroke: {text} !important; }}\n\
        #crosshead path {{ fill: {text} !important; stroke: {text} !important; }}\n\
        .messageText {{ fill: {text} !important; }}\n\
        .loopText, .loopText>tspan {{ fill: {text} !important; }}\n\
        .loopLine {{ stroke: {actor_border} !important; fill: {actor_border} !important; }}\n\
        .note {{ stroke: {note_border} !important; fill: {note_bg} !important; }}\n\
        .noteText, .noteText>tspan {{ fill: {text} !important; }}\n\
        .activation0, .activation1, .activation2 {{ fill: {secondary} !important; stroke: {border} !important; }}\n\
        .labelBox {{ stroke: {actor_border} !important; fill: {actor_bg} !important; }}\n\
        .actor-man line {{ stroke: {actor_border} !important; fill: none !important; }}\n\
        .actor-man circle {{ stroke: {actor_border} !important; fill: {actor_bg} !important; }}\n\
        .pieTitleText {{ fill: {text} !important; }}\n\
        .slice {{ fill: {text} !important; }}\n\
        .legend text {{ fill: {text} !important; }}\n\
        .pieOuterCircle {{ stroke: {border} !important; }}\n\
        .pieCircle {{ stroke: {border} !important; }}"
    );
    write_timeline_css(&mut raw_css, theme);
    let _ = writeln!(
        raw_css,
        "text.journey-section, text.task {{ fill: {text} !important; }}\n\
        .relationshipLabelBox {{ fill: {tertiary} !important; opacity: 0.7; background-color: {tertiary} !important; }}\n\
        .labelBkg {{ background-color: {tertiary} !important; }}\n\
        .edgeLabel .label {{ fill: {text} !important; }}\n\
        .label {{ color: {text} !important; }}\n\
        .relationshipLine {{ stroke: {line} !important; fill: none !important; }}\n\
        .entityBox {{ fill: {primary}; stroke: {border}; }}\n\
        .node .row-rect-odd path {{ fill: {er_odd} !important; }}\n\
        .node .row-rect-even path {{ fill: {er_even} !important; }}\n\
        .edge-thickness-normal {{ stroke-width: 1px; }}\n\
        .relation {{ stroke: {line}; stroke-width: 1; fill: none; }}\n\
        .edgePaths path {{ fill: none; }}\n\
        .marker {{ fill: {line} !important; stroke: {line} !important; }}\n\
        .marker.er {{ fill: none !important; stroke: {line} !important; }}\n\
        .composition {{ fill: {line} !important; stroke: {line} !important; stroke-width: 1; }}\n\
        .extension {{ fill: transparent !important; stroke: {line} !important; stroke-width: 1; }}\n\
        .aggregation {{ fill: transparent !important; stroke: {line} !important; stroke-width: 1; }}\n\
        .dependency {{ fill: {line} !important; stroke: {line} !important; stroke-width: 1; }}\n\
        .lollipop {{ fill: {primary} !important; stroke: {line} !important; stroke-width: 1; }}\n\
        .sectionTitle0, .sectionTitle1, .sectionTitle2, .sectionTitle3 {{ fill: {text} !important; }}\n\
        .sectionTitle {{ font-family: {font} !important; }}\n\
        .taskTextOutsideRight {{ fill: {text} !important; font-family: {font} !important; }}\n\
        .taskTextOutsideLeft {{ fill: {text} !important; }}\n\
        .active0, .active1, .active2, .active3 {{ fill: {secondary} !important; stroke: {border} !important; }}\n\
        .activeText0, .activeText1, .activeText2, .activeText3 {{ fill: {text} !important; }}\n\
        .done0, .done1, .done2, .done3 {{ stroke: {border} !important; fill: {secondary} !important; stroke-width: 2; }}\n\
        .doneText0, .doneText1, .doneText2, .doneText3 {{ fill: {text} !important; }}\n\
        .crit0, .crit1, .crit2, .crit3 {{ fill: {error} !important; stroke: {error} !important; }}\n\
        .critText0, .critText1, .critText2, .critText3 {{ fill: {error_text} !important; }}\n\
        .activeCrit0, .activeCrit1, .activeCrit2, .activeCrit3 {{ fill: {warning} !important; stroke: {warning} !important; }}\n\
        .activeCritText0, .activeCritText1, .activeCritText2, .activeCritText3 {{ fill: {warning_text} !important; }}\n\
        .doneCrit0, .doneCrit1, .doneCrit2, .doneCrit3 {{ fill: {error} !important; stroke: {border} !important; stroke-width: 2; }}\n\
        .doneCritText0, .doneCritText1, .doneCritText2, .doneCritText3 {{ fill: {error_text} !important; }}\n\
        .titleText {{ fill: {text} !important; font-family: {font} !important; }}\n\
        .grid .tick text {{ fill: {text} !important; font-family: {font} !important; }}\n\
        .grid .tick {{ stroke: {border} !important; }}"
    );
    write_git_branch_css(&mut raw_css, theme);
    let _ = writeln!(
        raw_css,
        ".commit-merge {{ stroke: {primary}; fill: {primary}; }}\n\
        .commit-reverse {{ stroke: {primary}; fill: {primary}; stroke-width: 3; }}\n\
        .commit-highlight-inner {{ stroke: {primary}; fill: {primary}; }}\n\
        .tag-label {{ font-size: 10px; fill: {text}; }}\n\
        .tag-label-bkg {{ fill: {primary}; stroke: {border}; }}\n\
        .tag-hole {{ fill: {line}; }}\n\
        .commit-label {{ fill: {text}; }}\n\
        .commit-label-bkg {{ fill: {edge_label_bg}; }}\n\
        .commit-id, .commit-msg, .branch-label {{ fill: {text}; color: {text}; font-family: {font}; }}"
    );
    write_accent_css(&mut raw_css, theme);
    let _ = writeln!(raw_css, ".data-point text {{ fill: {text} !important; }}");
    write_chart_color_css(&mut raw_css, theme);

    scope_css(&raw_css, svg_id)
}
