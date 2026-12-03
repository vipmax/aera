use std::collections::{HashSet, VecDeque};

use anyhow::Result;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use super::ReaderIter;

const FALLBACK_TEXT_CLASS: &str = "merman-foreignobject-fallback-text";

fn collect_native_text_contents(svg: &str) -> HashSet<String> {
    let mut contents = HashSet::new();
    let mut reader = Reader::from_str(svg);
    reader.config_mut().check_end_names = false;

    let mut in_native_text = false;
    let mut current = String::new();
    for event in ReaderIter::new(reader) {
        match event {
            Ok(Event::Start(e)) if e.name().as_ref() == b"text" => {
                in_native_text = !is_fallback_text(&e);
                current.clear();
            }
            Ok(Event::Text(t)) if in_native_text => {
                if let Ok(decoded) = t.decode() {
                    current.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"text" => {
                if in_native_text {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        contents.insert(trimmed.to_string());
                    }
                }
                in_native_text = false;
            }
            _ => {}
        }
    }
    contents
}

fn is_fallback_text(e: &BytesStart<'_>) -> bool {
    e.try_get_attribute("class")
        .ok()
        .flatten()
        .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok())
        .is_some_and(|v| v.split_whitespace().any(|c| c == FALLBACK_TEXT_CLASS))
}

struct StripForeignObject<'a, I> {
    inner: I,
    foreign_depth: usize,
    native_text_contents: HashSet<String>,
    buffer: Vec<Event<'a>>,
    fallback_depth: usize,
    buffered_text: String,
    output: VecDeque<Event<'a>>,
}

impl<'a, I: Iterator<Item = Result<Event<'a>>>> Iterator for StripForeignObject<'a, I> {
    type Item = Result<Event<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.output.pop_front() {
                return Some(Ok(event));
            }

            let event = match self.inner.next()? {
                Ok(event) => event,
                Err(e) => return Some(Err(e)),
            };

            match &event {
                Event::Start(e) if e.name().as_ref() == b"foreignObject" => {
                    self.foreign_depth += 1;
                    continue;
                }
                Event::Start(_) if self.foreign_depth > 0 => {
                    self.foreign_depth += 1;
                    continue;
                }
                Event::End(_) if self.foreign_depth > 0 => {
                    self.foreign_depth -= 1;
                    continue;
                }
                Event::Empty(e) if e.name().as_ref() == b"foreignObject" => {
                    continue;
                }
                _ if self.foreign_depth > 0 => {
                    continue;
                }
                _ => {}
            }

            if self.fallback_depth > 0 {
                self.buffer_fallback_event(event);
                continue;
            }

            if let Event::Start(e) = &event
                && e.name().as_ref() == b"g"
                && is_fallback_group(e)
            {
                self.fallback_depth = 1;
                self.buffered_text.clear();
                self.buffer.push(event);
                continue;
            }

            return Some(Ok(event));
        }
    }
}

impl<'a, I> StripForeignObject<'a, I> {
    fn buffer_fallback_event(&mut self, event: Event<'a>) {
        match &event {
            Event::Start(_) => self.fallback_depth += 1,
            Event::End(_) => self.fallback_depth = self.fallback_depth.saturating_sub(1),
            Event::Text(t) => {
                if let Ok(decoded) = t.decode() {
                    self.buffered_text.push_str(&decoded);
                }
            }
            _ => {}
        }
        self.buffer.push(event);

        if self.fallback_depth == 0 {
            let is_duplicate = self
                .native_text_contents
                .contains(self.buffered_text.trim());
            let group = std::mem::take(&mut self.buffer);
            if !is_duplicate {
                self.output.extend(group);
            }
        }
    }
}

fn is_fallback_group(e: &BytesStart<'_>) -> bool {
    e.try_get_attribute("data-merman-foreignobject")
        .ok()
        .flatten()
        .is_some_and(|attr| attr.value.as_ref() == b"fallback")
}

pub(super) fn process<'a>(
    inner: impl Iterator<Item = Result<Event<'a>>>,
    svg: &str,
) -> impl Iterator<Item = Result<Event<'a>>> {
    let native_text_contents = if svg.contains("data-merman-foreignobject=\"fallback\"") {
        collect_native_text_contents(svg)
    } else {
        HashSet::new()
    };
    StripForeignObject {
        inner,
        foreign_depth: 0,
        native_text_contents,
        buffer: Vec::new(),
        fallback_depth: 0,
        buffered_text: String::new(),
        output: VecDeque::new(),
    }
}
