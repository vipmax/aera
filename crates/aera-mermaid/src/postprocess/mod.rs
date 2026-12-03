use std::borrow::Cow;

use anyhow::{Context as _, Result};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};

use crate::theme::MermaidTheme;

mod accent_colors;
mod element_fixup;
mod inject_css;
mod strip_foreignobject;

pub(super) fn postprocess(svg: &str, theme: &MermaidTheme) -> Result<String> {
    let svg_id = extract_svg_id(svg);

    let mut reader = Reader::from_str(svg);
    reader.config_mut().check_end_names = false;
    let events = ReaderIter::new(reader);
    let events = strip_foreignobject::process(events, svg);
    let events = element_fixup::process(events, theme);
    let events = accent_colors::process(events, theme);
    let events = inject_css::process(events, theme, &svg_id);

    let mut writer = quick_xml::Writer::new(Vec::with_capacity(svg.len()));
    for event in events {
        writer.write_event(event?)?;
    }
    String::from_utf8(writer.into_inner()).context("SVG output is not valid UTF-8")
}

fn extract_svg_id(svg: &str) -> String {
    let mut reader = Reader::from_str(svg);
    reader.config_mut().check_end_names = false;
    for event in ReaderIter::new(reader) {
        let Ok(Event::Start(e) | Event::Empty(e)) = event else {
            continue;
        };
        if e.name().as_ref() == b"svg" {
            return e
                .try_get_attribute("id")
                .ok()
                .flatten()
                .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok())
                .map_or_else(String::new, Cow::into_owned);
        }
    }
    String::new()
}

pub(super) struct ReaderIter<'a> {
    reader: Reader<&'a [u8]>,
    done: bool,
}

impl<'a> ReaderIter<'a> {
    pub(super) fn new(reader: Reader<&'a [u8]>) -> Self {
        Self {
            reader,
            done: false,
        }
    }
}

impl<'a> Iterator for ReaderIter<'a> {
    type Item = Result<Event<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.reader.read_event() {
            Ok(Event::Eof) => {
                self.done = true;
                None
            }
            Ok(event) => Some(Ok(event)),
            Err(e) => {
                self.done = true;
                Some(Err(e.into()))
            }
        }
    }
}
