use ratatui::layout::{Alignment, Constraint, Direction, Flex, Layout, Margin, Rect, Spacing};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};
use ratatui::Frame;
use std::collections::BTreeMap;
use yuai::ir::StyleValue;
pub use yuai_source_rust::{
    Bundle, InputEvent, OutputBatch, RenderedNode, Route, SourceBinding, StreamDeliveryOp, Target,
    Value, YuaiHost,
};

pub mod bridge;

pub const PORT_MANIFEST_JSON: &str = include_str!("../tui.port.json");

/// Build the default Ratatui terminal Target descriptor for a given width (in columns) and color scheme.
pub fn default_target(scheme: impl Into<String>, width_cols: u32) -> Target {
    Target {
        port: "tui".into(),
        form: "terminal".into(),
        scheme: scheme.into(),
        width: width_cols,
        capabilities: vec![
            "keyboard".into(),
            "text_only".into(),
            "ansi_color".into(),
            "unicode_box".into(),
            "mouse".into(),
        ],
        packs: Vec::new(),
    }
}

pub fn parse_color(raw: &str) -> Option<Color> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Color::Rgb(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color::Rgb(r, g, b))
            }
            _ => None,
        };
    }
    match s.to_ascii_lowercase().as_str() {
        "white" => Some(Color::White),
        "black" => Some(Color::Black),
        "red" => Some(Color::Red),
        "green" => Some(Color::Green),
        "yellow" => Some(Color::Yellow),
        "blue" => Some(Color::Blue),
        "cyan" => Some(Color::Cyan),
        "magenta" | "purple" => Some(Color::Magenta),
        "gray" | "grey" | "dim" => Some(Color::DarkGray),
        _ => None,
    }
}

/// Interactive focusable entry discovered during tree traversal for keyboard navigation (Tab / Enter / typing).
#[derive(Debug, Clone)]
pub struct FocusTarget {
    pub node_id: u32,
    pub tag: String,
    pub label: String,
    pub events: Vec<String>,
}

/// Custom Ratatui widget callback registered for `widget Name { ... }` contracts (e.g. `Sparkline`, `Gauge`).
pub type WidgetDrawer =
    Box<dyn Fn(&RenderedNode, &BTreeMap<String, String>, Rect, &mut Frame<'_>)>;

/// Interactive Ratatui target driver wrapping a pure `YuaiHost`.
pub struct RatatuiDriver {
    pub host: YuaiHost,
    pub focus_index: usize,
    pub focusables: Vec<FocusTarget>,
    pub widgets: BTreeMap<String, WidgetDrawer>,
    theme: BTreeMap<String, String>,
    styles: BTreeMap<String, BTreeMap<String, String>>,
}

impl RatatuiDriver {
    pub fn new(host: YuaiHost) -> Self {
        let mut driver = Self {
            host,
            focus_index: 0,
            focusables: Vec::new(),
            widgets: BTreeMap::new(),
            theme: BTreeMap::new(),
            styles: BTreeMap::new(),
        };
        driver.sync();
        driver
    }

    pub fn register_widget<F>(&mut self, name: impl Into<String>, drawer: F)
    where
        F: Fn(&RenderedNode, &BTreeMap<String, String>, Rect, &mut Frame<'_>) + 'static,
    {
        self.widgets.insert(name.into(), Box::new(drawer));
    }

    pub fn sync(&mut self) {
        self.rebuild_styles();
        self.focusables.clear();
        collect_focusables(self.host.rendered(), &mut self.focusables);
        if self.focus_index >= self.focusables.len() {
            self.focus_index = 0;
        }
    }

    pub fn focused_node_id(&self) -> Option<u32> {
        self.focusables.get(self.focus_index).map(|f| f.node_id)
    }

    pub fn focus_next(&mut self) {
        if !self.focusables.is_empty() {
            self.focus_index = (self.focus_index + 1) % self.focusables.len();
        }
    }

    pub fn focus_prev(&mut self) {
        if !self.focusables.is_empty() {
            self.focus_index = if self.focus_index == 0 {
                self.focusables.len() - 1
            } else {
                self.focus_index - 1
            };
        }
    }

    /// Activate the currently focused element (dispatches `click` or `change`).
    pub fn activate_focused(&mut self) -> Option<OutputBatch> {
        let target = self.focusables.get(self.focus_index)?.clone();
        let batch = if target.events.iter().any(|e| e == "click") {
            self.host
                .send_user_event(target.node_id, "click", Value::Null)
        } else if target.events.iter().any(|e| e == "change") {
            self.host
                .send_user_event(target.node_id, "change", Value::Bool(true))
        } else {
            return None;
        };
        self.sync();
        Some(batch)
    }

    pub fn send_input_to_focused(&mut self, value: impl Into<String>) -> Option<OutputBatch> {
        let target = self.focusables.get(self.focus_index)?.clone();
        if !target.events.iter().any(|e| e == "input") {
            return None;
        }
        let batch = self
            .host
            .send_user_event(target.node_id, "input", Value::String(value.into()));
        self.sync();
        Some(batch)
    }

    pub fn trigger_shortcut(&mut self, spec: &str) -> Option<OutputBatch> {
        let id = self
            .host
            .vm
            .active_listeners
            .iter()
            .find(|(_, l)| l.kind == "shortcut" && l.spec.as_deref() == Some(spec))
            .map(|(id, _)| id.clone())?;
        let batch = self.host.send_host_event(id, Value::Null);
        self.sync();
        Some(batch)
    }

    pub fn resize(&mut self, width_cols: u32) -> OutputBatch {
        let mut target = self.host.vm.target.clone();
        target.width = width_cols;
        let batch = self.host.set_target(target);
        self.sync();
        batch
    }

    /// Render the current Yuai tree directly onto a `ratatui::Frame`.
    pub fn draw(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        let focused = self.focused_node_id();
        self.render_list(self.host.rendered(), area, Direction::Vertical, None, focused, frame);
    }

    fn render_list(
        &self,
        nodes: &[RenderedNode],
        area: Rect,
        direction: Direction,
        container_style: Option<&BTreeMap<String, String>>,
        focused: Option<u32>,
        frame: &mut Frame<'_>,
    ) {
        if nodes.is_empty() || area.width == 0 || area.height == 0 {
            return;
        }

        let visible: Vec<&RenderedNode> = nodes
            .iter()
            .filter(|n| self.resolve_node_styles(n).get("display").map(String::as_str) != Some("none"))
            .collect();
        if visible.is_empty() {
            return;
        }

        let constraints: Vec<Constraint> = visible
            .iter()
            .map(|n| self.node_constraint(n, direction))
            .collect();
        let mut layout = Layout::default()
            .direction(direction)
            .constraints(constraints);
        if let Some(cs) = container_style {
            if let Some(gap) = cs.get("gap").and_then(|v| parse_cells(v)) {
                layout = layout.spacing(Spacing::Space(gap));
            }
            if let Some(jc) = cs.get("justify-content").map(String::as_str) {
                layout = layout.flex(match jc {
                    "center" => Flex::Center,
                    "flex-end" | "end" => Flex::End,
                    "space-between" => Flex::SpaceBetween,
                    "space-around" | "space-evenly" => Flex::SpaceAround,
                    _ => Flex::Start,
                });
            }
        }
        let chunks = layout.split(area);

        for (node, chunk) in visible.into_iter().zip(chunks.iter().copied()) {
            self.render_node(node, chunk, focused, frame);
        }
    }

    fn node_constraint(&self, node: &RenderedNode, direction: Direction) -> Constraint {
        match node {
            RenderedNode::Text { .. } => Constraint::Length(1),
            RenderedNode::Element { tag, .. } => {
                let s = self.resolve_node_styles(node);
                let primary = match direction {
                    Direction::Horizontal => s.get("width"),
                    Direction::Vertical => s.get("height"),
                };
                if let Some(c) = primary.and_then(|v| parse_constraint(v)) {
                    return c;
                }
                if let Some(c) = s.get("flex-basis").and_then(|v| parse_constraint(v)) {
                    return c;
                }
                if let Some(grow) = s.get("flex-grow").and_then(|v| v.parse::<u16>().ok()) {
                    if grow >= 1 {
                        return Constraint::Fill(grow);
                    }
                }
                if tag == "Spacer" {
                    return Constraint::Fill(1);
                }
                let min_key = match direction {
                    Direction::Horizontal => "min-width",
                    Direction::Vertical => "min-height",
                };
                if let Some(n) = s.get(min_key).and_then(|v| parse_cells(v)) {
                    return Constraint::Min(n);
                }
                let max_key = match direction {
                    Direction::Horizontal => "max-width",
                    Direction::Vertical => "max-height",
                };
                if let Some(n) = s.get(max_key).and_then(|v| parse_cells(v)) {
                    return Constraint::Max(n);
                }
                match tag.as_str() {
                    "Heading" | "Text" | "Span" | "Code" | "Link" => Constraint::Length(1),
                    "Button" | "Checkbox" | "Toggle" => match direction {
                        Direction::Vertical => Constraint::Length(1),
                        Direction::Horizontal => Constraint::Min(10),
                    },
                    "Input" => Constraint::Length(3),
                    "Item" => Constraint::Length(1),
                    _ => Constraint::Min(3),
                }
            }
        }
    }

    fn render_node(
        &self,
        node: &RenderedNode,
        area: Rect,
        focused: Option<u32>,
        frame: &mut Frame<'_>,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        match node {
            RenderedNode::Text { text, .. } => {
                frame.render_widget(Paragraph::new(text.as_str()).wrap(Wrap { trim: false }), area);
            }
            RenderedNode::Element {
                id,
                tag,
                attrs,
                children,
                ..
            } => {
                let s = self.resolve_node_styles(node);
                if let Some(custom) = self.widgets.get(tag) {
                    custom(node, &s, area, frame);
                    return;
                }

                let is_focused = focused == Some(*id);
                let mut rstyle = to_ratatui_style(&s);
                if is_focused {
                    rstyle = rstyle.add_modifier(Modifier::REVERSED);
                }

                let align = parse_alignment(s.get("text-align").map(String::as_str));
                let wrap = s.get("white-space").map(String::as_str) != Some("nowrap");

                match tag.as_str() {
                    "Spacer" => {}
                    "Heading" | "h1" | "h2" | "h3" => {
                        let text = collect_text(children);
                        let hstyle = if s.get("font-weight").map(String::as_str) == Some("normal") {
                            rstyle
                        } else {
                            rstyle.add_modifier(Modifier::BOLD)
                        };
                        let mut p = Paragraph::new(text).style(hstyle);
                        if let Some(a) = align { p = p.alignment(a); }
                        frame.render_widget(p, area);
                    }
                    "Text" | "p" | "Span" | "span" | "Code" | "code" | "Link" => {
                        let text = collect_text(children);
                        let mut p = Paragraph::new(text).style(rstyle);
                        if wrap { p = p.wrap(Wrap { trim: false }); }
                        if let Some(a) = align { p = p.alignment(a); }
                        frame.render_widget(p, area);
                    }
                    "Button" | "button" => {
                        let label = format!("[ {} ]", collect_text(children));
                        let mut p = Paragraph::new(label).style(rstyle);
                        if let Some(a) = align { p = p.alignment(a); }
                        frame.render_widget(p, area);
                    }
                    "Checkbox" => {
                        let checked = attrs.get("checked").map(String::as_str) == Some("true");
                        let mark = if checked { "[x]" } else { "[ ]" };
                        frame.render_widget(Paragraph::new(mark).style(rstyle), area);
                    }
                    "Toggle" => {
                        let checked = attrs.get("checked").map(String::as_str) == Some("true");
                        let mark = if checked { "(● ON )" } else { "(○ OFF)" };
                        frame.render_widget(Paragraph::new(mark).style(rstyle), area);
                    }
                    "Input" | "input" => {
                        let val = attrs.get("value").map(String::as_str).unwrap_or("");
                        let ph = attrs.get("placeholder").map(String::as_str).unwrap_or("");
                        let display = if val.is_empty() { ph } else { val };
                        let block = Block::default().borders(Borders::ALL).style(rstyle);
                        frame.render_widget(Paragraph::new(display).block(block), area);
                    }
                    "Item" | "li" => {
                        let prefix = if is_focused { "> " } else { "• " };
                        let line = format!("{}{}", prefix, collect_text(children));
                        let mut p = Paragraph::new(line).style(rstyle);
                        if let Some(a) = align { p = p.alignment(a); }
                        frame.render_widget(p, area);
                    }
                    "Layer" => {
                        let popup = centered_rect(70, 50, area);
                        frame.render_widget(Clear, popup);
                        let mut block = Block::default().borders(Borders::ALL).style(rstyle);
                        if let Some(title) = attrs.get("title") {
                            block = block.title(title.as_str());
                        }
                        let inner = block.inner(popup);
                        frame.render_widget(block, popup);
                        self.render_list(children, inner, Direction::Vertical, Some(&s), focused, frame);
                    }
                    _ => {
                        let dir = match s.get("flex-direction").map(String::as_str) {
                            Some("row" | "row-reverse") => Direction::Horizontal,
                            Some("column" | "column-reverse") => Direction::Vertical,
                            _ if tag == "Row" => Direction::Horizontal,
                            _ => Direction::Vertical,
                        };
                        let inner = render_container_block(&s, attrs, area, frame);
                        self.render_list(children, inner, dir, Some(&s), focused, frame);
                    }
                }
            }
        }
    }

    fn rebuild_styles(&mut self) {
        let target = &self.host.vm.target;
        let named = &self.host.vm.bundle.targets;
        self.theme.clear();
        for th in &self.host.vm.bundle.themes {
            for (k, v) in &th.tokens {
                self.theme.insert(k.clone(), v.clone());
            }
            for rule in &th.rules {
                if target.matches(&rule.predicate, named) {
                    for (k, v) in &rule.tokens {
                        self.theme.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        self.styles.clear();
        let all_styles = self
            .host
            .vm
            .bundle
            .styles
            .iter()
            .chain(self.host.vm.bundle.components.iter().flat_map(|c| c.styles.iter()));
        for sdef in all_styles {
            let mut props = BTreeMap::new();
            for p in &sdef.props {
                if let StyleValue::Static(v) = &p.value {
                    props.insert(p.name.clone(), expand_tokens(v, &self.theme));
                }
            }
            for rule in &sdef.rules {
                if target.matches(&rule.predicate, named) {
                    for p in &rule.props {
                        if let StyleValue::Static(v) = &p.value {
                            props.insert(p.name.clone(), expand_tokens(v, &self.theme));
                        }
                    }
                }
            }
            self.styles.insert(sdef.class_name.clone(), props);
        }
    }

    pub fn resolve_node_styles(&self, node: &RenderedNode) -> BTreeMap<String, String> {
        let mut merged = BTreeMap::new();
        if let RenderedNode::Element {
            style_id,
            extra_style_ids,
            style_props,
            ..
        } = node
        {
            if let Some(sid) = style_id {
                if let Some(base) = self.styles.get(sid) {
                    merged.extend(base.clone());
                }
            }
            for extra in extra_style_ids {
                if let Some(base) = self.styles.get(extra) {
                    merged.extend(base.clone());
                }
            }
            for (k, v) in style_props {
                let prop = k.rsplit("--").next().unwrap_or(k);
                merged.insert(prop.to_string(), expand_tokens(v, &self.theme));
            }
        }
        merged
    }
}

fn parse_cells(raw: &str) -> Option<u16> {
    let s = raw.trim();
    if let Some(n) = s.strip_suffix("px") {
        let px = n.trim().parse::<f32>().ok()?;
        return Some(if px <= 0.0 { 0 } else { (px / 8.0).round().max(1.0) as u16 });
    }
    let clean = s
        .strip_suffix("cells")
        .or_else(|| s.strip_suffix("rem"))
        .or_else(|| s.strip_suffix("em"))
        .or_else(|| s.strip_suffix("ch"))
        .unwrap_or(s);
    clean.trim().parse::<f32>().ok().map(|v| v.max(0.0).round() as u16)
}

fn parse_constraint(raw: &str) -> Option<Constraint> {
    let s = raw.trim();
    if let Some(p) = s.strip_suffix('%') {
        return p.trim().parse::<u16>().ok().map(Constraint::Percentage);
    }
    parse_cells(s).map(Constraint::Length)
}

fn parse_alignment(raw: Option<&str>) -> Option<Alignment> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "left" | "start" => Some(Alignment::Left),
        "center" => Some(Alignment::Center),
        "right" | "end" => Some(Alignment::Right),
        _ => None,
    }
}

fn render_container_block(
    s: &BTreeMap<String, String>,
    attrs: &BTreeMap<String, String>,
    mut area: Rect,
    frame: &mut Frame<'_>,
) -> Rect {
    if let Some(m) = s.get("margin").and_then(|v| parse_cells(v)) {
        area = area.inner(Margin { horizontal: m, vertical: m });
    }

    let mut borders = Borders::NONE;
    let mut border_color = s.get("border-color").and_then(|v| parse_color(v));
    let mut border_type = match s.get("border-style").map(String::as_str) {
        Some("rounded") => BorderType::Rounded,
        Some("double") => BorderType::Double,
        Some("thick") => BorderType::Thick,
        Some("quadrant" | "quadrant-inside") => BorderType::QuadrantInside,
        Some("quadrant-outside") => BorderType::QuadrantOutside,
        _ => BorderType::Plain,
    };

    if let Some(raw) = s.get("border").map(String::as_str) {
        let trimmed = raw.trim();
        if trimmed != "none" && trimmed != "0" && trimmed != "0px" {
            borders = Borders::ALL;
            for tok in trimmed.split_whitespace() {
                if border_color.is_none() {
                    if let Some(c) = parse_color(tok) { border_color = Some(c); }
                }
                match tok {
                    "rounded" => border_type = BorderType::Rounded,
                    "double" => border_type = BorderType::Double,
                    "thick" => border_type = BorderType::Thick,
                    _ => {}
                }
            }
        }
    }
    for (key, flag) in [
        ("border-top", Borders::TOP),
        ("border-right", Borders::RIGHT),
        ("border-bottom", Borders::BOTTOM),
        ("border-left", Borders::LEFT),
    ] {
        if let Some(v) = s.get(key).map(String::as_str) {
            if v == "none" || v == "0" {
                borders.remove(flag);
            } else {
                borders.insert(flag);
            }
        }
    }

    let p_all = s.get("padding").and_then(|v| parse_cells(v)).unwrap_or(0);
    let padding = Padding::new(
        s.get("padding-left").and_then(|v| parse_cells(v)).unwrap_or(p_all),
        s.get("padding-right").and_then(|v| parse_cells(v)).unwrap_or(p_all),
        s.get("padding-top").and_then(|v| parse_cells(v)).unwrap_or(p_all),
        s.get("padding-bottom").and_then(|v| parse_cells(v)).unwrap_or(p_all),
    );

    let needs_block = borders != Borders::NONE
        || padding != Padding::ZERO
        || s.contains_key("background")
        || s.contains_key("color")
        || attrs.contains_key("title");

    if needs_block {
        let mut block = Block::default()
            .borders(borders)
            .border_type(border_type)
            .padding(padding)
            .style(to_ratatui_style(s));
        if let Some(bc) = border_color {
            block = block.border_style(Style::default().fg(bc));
        }
        if let Some(title) = attrs.get("title") {
            if s.get("title-position").map(String::as_str) == Some("bottom") {
                block = block.title_bottom(title.as_str());
            } else {
                block = block.title_top(title.as_str());
            }
            if let Some(ta) = parse_alignment(s.get("title-align").map(String::as_str)) {
                block = block.title_alignment(ta);
            }
        }
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    }
}

fn is_truthy_flag(v: &str) -> bool {
    !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "none" | "no")
}

fn to_ratatui_style(s: &BTreeMap<String, String>) -> Style {
    let mut style = Style::default();
    if let Some(fg) = s.get("color").and_then(|v| parse_color(v)) {
        style = style.fg(fg);
    }
    if let Some(bg) = s.get("background").and_then(|v| parse_color(v)) {
        style = style.bg(bg);
    }
    if matches!(
        s.get("font-weight").map(String::as_str),
        Some("bold" | "600" | "700" | "800" | "900" | "bolder")
    ) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if matches!(s.get("font-style").map(String::as_str), Some("italic" | "oblique")) {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if let Some(dec) = s.get("text-decoration") {
        for tok in dec.split_whitespace() {
            match tok {
                "underline" => style = style.add_modifier(Modifier::UNDERLINED),
                "line-through" => style = style.add_modifier(Modifier::CROSSED_OUT),
                _ => {}
            }
        }
    }
    if s.get("dim").is_some_and(|v| is_truthy_flag(v)) {
        style = style.add_modifier(Modifier::DIM);
    }
    if let Some(b) = s.get("blink") {
        if is_truthy_flag(b) {
            let m = if matches!(b.trim(), "rapid" | "fast") {
                Modifier::RAPID_BLINK
            } else {
                Modifier::SLOW_BLINK
            };
            style = style.add_modifier(m);
        }
    }
    if s.get("reversed").is_some_and(|v| is_truthy_flag(v)) {
        style = style.add_modifier(Modifier::REVERSED);
    }
    if s.get("hidden").is_some_and(|v| is_truthy_flag(v)) {
        style = style.add_modifier(Modifier::HIDDEN);
    }
    style
}

fn collect_text(nodes: &[RenderedNode]) -> String {
    let mut parts = Vec::new();
    for n in nodes {
        match n {
            RenderedNode::Text { text, .. } => parts.push(text.clone()),
            RenderedNode::Element { children, .. } => {
                let inner = collect_text(children);
                if !inner.is_empty() {
                    parts.push(inner);
                }
            }
        }
    }
    parts.join(" ")
}

fn collect_focusables(nodes: &[RenderedNode], out: &mut Vec<FocusTarget>) {
    for n in nodes {
        if let RenderedNode::Element {
            id,
            tag,
            events,
            children,
            ..
        } = n
        {
            if !events.is_empty() {
                out.push(FocusTarget {
                    node_id: *id,
                    tag: tag.clone(),
                    label: collect_text(children),
                    events: events.clone(),
                });
            }
            collect_focusables(children, out);
        }
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(v[1])[1]
}

fn expand_tokens(raw: &str, theme: &BTreeMap<String, String>) -> String {
    if !raw.contains('$') || theme.is_empty() {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$'
            && i + 1 < chars.len()
            && (chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_')
        {
            let start = i + 1;
            let mut end = start;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric() || chars[end] == '_' || chars[end] == '-')
            {
                end += 1;
            }
            let name: String = chars[start..end].iter().collect();
            if let Some(val) = theme.get(&name) {
                out.push_str(val);
            } else {
                out.push('$');
                out.push_str(&name);
            }
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn renders_yuai_component_to_ratatui_buffer_and_handles_focus_activation() {
        let port = yuai::ports::port_def_from_json(PORT_MANIFEST_JSON)
            .expect("tui.port.json parses cleanly");
        assert_eq!(port.name, "tui");
        assert_eq!(port.form, "terminal");

        let src = r##"
component Main {
  signal count : Int = 0
  style frame { border: 1px solid #888; }
  fun render {
    <Column::frame>
      <Heading>"Yuai Ratatui"</Heading>
      <Text>"Count:#{count}"</Text>
      <Button onClick={count = count + 1}>"Bump"</Button>
    </Column>
  }
}
"##;
        let bundle = yuai::compiler::compile(src).expect("compile");
        let host = YuaiHost::new(
            bundle,
            Route::default(),
            default_target("dark", 60),
            BTreeMap::new(),
        );
        let mut driver = RatatuiDriver::new(host);

        let backend = TestBackend::new(40, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| driver.draw(f)).unwrap();
        let buf_text = buffer_to_string(terminal.backend().buffer());
        assert!(buf_text.contains("Yuai Ratatui"), "{}", buf_text);
        assert!(buf_text.contains("Count:0"), "{}", buf_text);
        assert!(buf_text.contains("[ Bump ]"), "{}", buf_text);

        // Activate focused Button ("Bump") -> Count becomes 1!
        driver.activate_focused().expect("activated button");
        terminal.draw(|f| driver.draw(f)).unwrap();
        let buf_after = buffer_to_string(terminal.backend().buffer());
        assert!(buf_after.contains("Count:1"), "{}", buf_after);
    }

    fn buffer_to_string(buf: &ratatui::buffer::Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }
}
