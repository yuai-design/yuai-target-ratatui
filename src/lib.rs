use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use std::collections::BTreeMap;
use yuai::ir::StyleValue;
pub use yuai_source_rust::{
    Bundle, InputEvent, OutputBatch, RenderedNode, Route, SourceBinding, StreamDeliveryOp, Target,
    Value, YuaiHost,
};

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
        self.render_list(self.host.rendered(), area, Direction::Vertical, focused, frame);
    }

    fn render_list(
        &self,
        nodes: &[RenderedNode],
        area: Rect,
        direction: Direction,
        focused: Option<u32>,
        frame: &mut Frame<'_>,
    ) {
        if nodes.is_empty() || area.width == 0 || area.height == 0 {
            return;
        }

        let constraints: Vec<Constraint> = nodes
            .iter()
            .map(|n| self.node_constraint(n, direction))
            .collect();
        let chunks = Layout::default()
            .direction(direction)
            .constraints(constraints)
            .split(area);

        for (node, chunk) in nodes.iter().zip(chunks.iter().copied()) {
            self.render_node(node, chunk, focused, frame);
        }
    }

    fn node_constraint(&self, node: &RenderedNode, direction: Direction) -> Constraint {
        match node {
            RenderedNode::Text { .. } => Constraint::Length(1),
            RenderedNode::Element { tag, .. } => {
                let s = self.resolve_node_styles(node);
                if s.get("flex-grow").map(String::as_str) == Some("1") || tag == "Spacer" {
                    return Constraint::Fill(1);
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

                match tag.as_str() {
                    "Spacer" => {}
                    "Heading" | "h1" | "h2" | "h3" => {
                        let text = collect_text(children);
                        frame.render_widget(
                            Paragraph::new(text).style(rstyle.add_modifier(Modifier::BOLD)),
                            area,
                        );
                    }
                    "Text" | "p" | "Span" | "span" | "Code" | "code" | "Link" => {
                        let text = collect_text(children);
                        frame.render_widget(
                            Paragraph::new(text).style(rstyle).wrap(Wrap { trim: false }),
                            area,
                        );
                    }
                    "Button" | "button" => {
                        let label = format!("[ {} ]", collect_text(children));
                        frame.render_widget(Paragraph::new(label).style(rstyle), area);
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
                        frame.render_widget(Paragraph::new(line).style(rstyle), area);
                    }
                    "Layer" => {
                        let popup = centered_rect(70, 50, area);
                        frame.render_widget(Clear, popup);
                        let block = Block::default().borders(Borders::ALL).title("Overlay");
                        let inner = block.inner(popup);
                        frame.render_widget(block, popup);
                        self.render_list(children, inner, Direction::Vertical, focused, frame);
                    }
                    "Row" => {
                        let inner = render_container_block(&s, area, frame);
                        self.render_list(children, inner, Direction::Horizontal, focused, frame);
                    }
                    _ => {
                        let inner = render_container_block(&s, area, frame);
                        self.render_list(children, inner, Direction::Vertical, focused, frame);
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

fn render_container_block(s: &BTreeMap<String, String>, area: Rect, frame: &mut Frame<'_>) -> Rect {
    if s.contains_key("border") {
        let block = Block::default()
            .borders(Borders::ALL)
            .style(to_ratatui_style(s));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    }
}

fn to_ratatui_style(s: &BTreeMap<String, String>) -> Style {
    let mut style = Style::default();
    if let Some(fg) = s.get("color").and_then(|v| parse_color(v)) {
        style = style.fg(fg);
    }
    if let Some(bg) = s.get("background").and_then(|v| parse_color(v)) {
        style = style.bg(bg);
    }
    if matches!(s.get("font-weight").map(String::as_str), Some("bold" | "700" | "800")) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if s.get("text-decoration").map(String::as_str) == Some("line-through") {
        style = style.add_modifier(Modifier::CROSSED_OUT);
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
