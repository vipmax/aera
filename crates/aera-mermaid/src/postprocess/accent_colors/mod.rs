mod class_diagram;
mod mindmap;
mod sequence_diagram;

use anyhow::Result;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

use crate::theme::MermaidTheme;

pub(crate) struct NodeRect {
    pub cx: f64,
    pub cy: f64,
    pub half_height: f64,
    pub accent_idx: usize,
}

#[derive(Default)]
pub(crate) struct NodeTracker {
    rects: Vec<NodeRect>,
    building: Option<NodeRect>,
}

impl NodeTracker {
    pub fn start_node(&mut self, cx: f64, cy: f64, half_height: f64, accent_idx: usize) {
        self.building = Some(NodeRect {
            cx,
            cy,
            half_height,
            accent_idx,
        });
    }

    pub fn maybe_finish_node(&mut self) {
        if let Some(rect) = self.building.take() {
            self.rects.push(rect);
        }
    }

    pub fn update_half_height(&mut self, e: &BytesStart<'_>) {
        if let Some(node) = &mut self.building
            && let Some(hh) = parse_path_half_height(e)
            && hh > node.half_height
        {
            node.half_height = hh;
        }
    }

    pub fn lookup_accent(&self, e: &BytesStart<'_>) -> Option<usize> {
        lookup_position_accent(&self.rects, e)
    }
}

pub(crate) fn parse_translate(e: &BytesStart<'_>) -> Option<(f64, f64)> {
    let attr = e.try_get_attribute("transform").ok()??;
    let val = attr.normalized_value(XmlVersion::Implicit1_0).ok()?;
    let inner = val.strip_prefix("translate(")?.strip_suffix(')')?;
    let (x_str, y_str) = inner.split_once(',')?;
    Some((x_str.trim().parse().ok()?, y_str.trim().parse().ok()?))
}

pub(crate) fn parse_path_half_height(e: &BytesStart<'_>) -> Option<f64> {
    let attr = e.try_get_attribute("d").ok()??;
    let d = attr.normalized_value(XmlVersion::Implicit1_0).ok()?;
    let rest = d.strip_prefix('M')?.trim_start();
    let y: f64 = rest
        .split([' ', ','])
        .filter(|token| !token.is_empty())
        .nth(1)?
        .parse()
        .ok()?;
    Some(y.abs())
}

const ACCENT_CLASSES: [&str; 8] = [
    "aera-accent-0",
    "aera-accent-1",
    "aera-accent-2",
    "aera-accent-3",
    "aera-accent-4",
    "aera-accent-5",
    "aera-accent-6",
    "aera-accent-7",
];

const CHART_COLOR_CLASSES: [&str; 8] = [
    "aera-chart-0",
    "aera-chart-1",
    "aera-chart-2",
    "aera-chart-3",
    "aera-chart-4",
    "aera-chart-5",
    "aera-chart-6",
    "aera-chart-7",
];

pub(crate) fn accent_class_name(index: usize) -> &'static str {
    ACCENT_CLASSES[index % ACCENT_CLASSES.len()]
}

fn chart_color_class_name(index: usize) -> &'static str {
    CHART_COLOR_CLASSES[index % CHART_COLOR_CLASSES.len()]
}

pub(crate) fn add_to_event<'a>(ev: &Event<'_>, e: &BytesStart<'_>, cl: &str) -> Result<Event<'a>> {
    let new_elem = add_class(e, cl)?;
    Ok(match ev {
        Event::Start(_) => Event::Start(new_elem),
        _ => Event::Empty(new_elem),
    })
}

pub(crate) fn add_class<'a>(e: &BytesStart<'_>, class_to_add: &str) -> Result<BytesStart<'a>> {
    let name = e.name();
    let tag = std::str::from_utf8(name.as_ref())?;
    let mut new_elem = BytesStart::new(tag.to_owned());
    let mut class_found = false;
    for attr in e.attributes() {
        let attr = attr?;
        if attr.key.local_name().as_ref() == b"class" {
            let existing = attr.normalized_value(XmlVersion::Implicit1_0)?;
            let mut new_class = String::with_capacity(existing.len() + 1 + class_to_add.len());
            new_class.push_str(&existing);
            new_class.push(' ');
            new_class.push_str(class_to_add);
            new_elem.push_attribute(("class", new_class.as_str()));
            class_found = true;
        } else {
            new_elem.push_attribute(attr);
        }
    }
    if !class_found {
        new_elem.push_attribute(("class", class_to_add));
    }
    Ok(new_elem)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AccentStackEntry {
    accent_idx: Option<usize>,
    tracks_node: bool,
}

impl AccentStackEntry {
    pub fn none() -> Self {
        Self {
            accent_idx: None,
            tracks_node: false,
        }
    }

    pub fn accent(accent_idx: usize, tracks_node: bool) -> Self {
        Self {
            accent_idx: Some(accent_idx),
            tracks_node,
        }
    }

    pub fn tracks_node(self) -> bool {
        self.tracks_node
    }

    fn accent_idx(self) -> Option<usize> {
        self.accent_idx
    }
}

pub(crate) fn current_stack_accent(stack: &[AccentStackEntry]) -> Option<usize> {
    stack.iter().rev().find_map(|entry| entry.accent_idx())
}

pub(crate) fn is_foreign_object_fallback_group(e: &BytesStart<'_>) -> Result<bool> {
    Ok(e.try_get_attribute("data-merman-foreignobject")?
        .is_some_and(|attr| attr.value.as_ref() == b"fallback"))
}

pub(crate) fn lookup_position_accent(node_rects: &[NodeRect], e: &BytesStart<'_>) -> Option<usize> {
    let parse_attr = |name| -> Option<f64> {
        e.try_get_attribute(name)
            .ok()??
            .normalized_value(XmlVersion::Implicit1_0)
            .ok()?
            .parse()
            .ok()
    };
    let x: f64 = parse_attr("x")?;
    let y: f64 = parse_attr("y")?;

    node_rects.iter().find_map(|rect| {
        let in_y = (y - rect.cy).abs() <= rect.half_height + 5.0;
        let in_x = (x - rect.cx).abs() <= rect.half_height * 2.0;
        (in_x && in_y).then_some(rect.accent_idx)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiagramType {
    Flowchart,
    Mindmap,
    ClassDiagram,
    StateDiagram,
    SequenceDiagram,
    Unhandled,
}

fn detect_diagram_type(e: &BytesStart<'_>) -> DiagramType {
    let Some(class) = e
        .try_get_attribute("class")
        .ok()
        .flatten()
        .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok())
    else {
        return DiagramType::SequenceDiagram;
    };

    for token in class.split_whitespace() {
        match token {
            "flowchart" => return DiagramType::Flowchart,
            "mindmap" | "mindmapDiagram" => return DiagramType::Mindmap,
            "classDiagram" => return DiagramType::ClassDiagram,
            "statediagram" => return DiagramType::StateDiagram,
            "journey" => return DiagramType::Unhandled,
            _ => {}
        }
    }

    DiagramType::SequenceDiagram
}

enum Handler {
    Pending,
    Passthrough,
    Flowchart(class_diagram::ClassDiagramAccents),
    Mindmap(mindmap::MindmapAccents),
    ClassDiagram(class_diagram::ClassDiagramAccents),
    StateDiagram(class_diagram::ClassDiagramAccents),
    Sequence(sequence_diagram::SequenceDiagramAccents),
}

struct AccentColors<'theme, I> {
    inner: I,
    theme: &'theme MermaidTheme,
    handler: Handler,
    in_legend: bool,
    legend_color_idx: usize,
    in_plot: bool,
    plot_depth: usize,
    plot_path_done: bool,
    pie_color_idx: usize,
    quadrant_point_idx: usize,
}

impl<'a, I: Iterator<Item = Result<Event<'a>>>> AccentColors<'_, I> {
    fn process_chart_colors(&mut self, event: Event<'a>) -> Result<Event<'a>> {
        match &event {
            Event::Start(e) | Event::Empty(e) if e.name().as_ref() == b"g" => {
                let is_start = matches!(event, Event::Start(_));
                if self.in_plot && is_start {
                    self.plot_depth += 1;
                }
                if let Some(class_attr) = e.try_get_attribute("class")? {
                    let class = class_attr.normalized_value(XmlVersion::Implicit1_0)?;
                    if class.as_ref() == "plot" {
                        if is_start && !self.in_plot {
                            self.in_plot = true;
                            self.plot_depth = 1;
                            self.plot_path_done = false;
                        }
                    } else if class.as_ref() == "legend" {
                        self.in_legend = true;
                    } else if class.as_ref() == "data-point" {
                        let accent_count = self.theme.accent_colors.len();
                        if accent_count > 0 {
                            let idx = self.quadrant_point_idx % accent_count;
                            self.quadrant_point_idx += 1;
                            return add_to_event(&event, e, accent_class_name(idx));
                        }
                    }
                }
                Ok(event)
            }

            Event::End(e) if e.name().as_ref() == b"g" => {
                if self.in_plot {
                    self.plot_depth = self.plot_depth.saturating_sub(1);
                    if self.plot_depth == 0 {
                        self.in_plot = false;
                    }
                }
                Ok(event)
            }

            Event::Start(e) | Event::Empty(e) if e.name().as_ref() == b"rect" => {
                if self.in_legend && self.legend_color_idx < 8 {
                    let class = chart_color_class_name(self.legend_color_idx);
                    self.legend_color_idx += 1;
                    self.in_legend = false;
                    add_to_event(&event, e, class)
                } else if self.in_plot {
                    add_to_event(&event, e, chart_color_class_name(0))
                } else {
                    Ok(event)
                }
            }

            Event::Start(e) | Event::Empty(e) if e.name().as_ref() == b"path" => {
                let class_val = e
                    .try_get_attribute("class")?
                    .map(|a| a.normalized_value(XmlVersion::Implicit1_0))
                    .transpose()?;

                if class_val.as_deref() == Some("pieCircle") {
                    let class = chart_color_class_name(self.pie_color_idx % 8);
                    self.pie_color_idx += 1;
                    add_to_event(&event, e, class)
                } else if self.in_plot
                    && !self.plot_path_done
                    && e.try_get_attribute("stroke")?.is_some()
                {
                    self.plot_path_done = true;
                    add_to_event(&event, e, chart_color_class_name(1))
                } else {
                    Ok(event)
                }
            }

            _ => Ok(event),
        }
    }
}

impl<'a, I: Iterator<Item = Result<Event<'a>>>> Iterator for AccentColors<'_, I> {
    type Item = Result<Event<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let event = match self.inner.next()? {
            Ok(ev) => ev,
            Err(e) => return Some(Err(e)),
        };

        if matches!(self.handler, Handler::Pending)
            && let Event::Start(e) | Event::Empty(e) = &event
            && e.name().as_ref() == b"svg"
        {
            let diagram_type = detect_diagram_type(e);
            let count = self.theme.accent_colors.len();
            self.handler = match diagram_type {
                DiagramType::Flowchart => {
                    Handler::Flowchart(class_diagram::ClassDiagramAccents::new(count))
                }
                DiagramType::Mindmap => Handler::Mindmap(mindmap::MindmapAccents::new()),
                DiagramType::ClassDiagram => {
                    Handler::ClassDiagram(class_diagram::ClassDiagramAccents::new(count))
                }
                DiagramType::StateDiagram => {
                    Handler::StateDiagram(class_diagram::ClassDiagramAccents::new(count))
                }
                DiagramType::SequenceDiagram => {
                    Handler::Sequence(sequence_diagram::SequenceDiagramAccents::new(count))
                }
                DiagramType::Unhandled => Handler::Passthrough,
            };
        }

        let event = match &mut self.handler {
            Handler::Flowchart(h) | Handler::ClassDiagram(h) | Handler::StateDiagram(h) => {
                h.process_event(event)
            }
            Handler::Mindmap(h) => h.process_event(event),
            Handler::Sequence(h) => h.process_event(event),
            Handler::Passthrough | Handler::Pending => Ok(event),
        };

        Some(match event {
            Ok(event) => self.process_chart_colors(event),
            err => err,
        })
    }
}

pub(super) fn process<'a, 'theme>(
    events: impl Iterator<Item = Result<Event<'a>>> + 'theme,
    theme: &'theme MermaidTheme,
) -> impl Iterator<Item = Result<Event<'a>>> + 'theme {
    AccentColors {
        inner: events,
        theme,
        handler: Handler::Pending,
        in_legend: false,
        legend_color_idx: 0,
        in_plot: false,
        plot_depth: 0,
        plot_path_done: false,
        pie_color_idx: 0,
        quadrant_point_idx: 0,
    }
}
