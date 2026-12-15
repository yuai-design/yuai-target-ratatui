# `yuai-target-ratatui`

Interactive terminal (TUI) target driver built on [Ratatui](https://ratatui.rs) and [`yuai-source-rust`](https://github.com/yuai-design/yuai-source-rust), shipping `tui.port.json` for [Yuai](https://github.com/yuai-design/yuai).

## Features
- Maps Yuai primitives (`Column`, `Row`, `Box`, `Heading`, `Text`, `Button`, `Input`, `Checkbox`, `Toggle`, `List`, `Item`, `Layer`, `Spacer`) to Ratatui layouts & widgets.
- Built-in keyboard focus ring (`focus_next`, `focus_prev`, `activate_focused`, `send_input_to_focused`) plus ambient `<Host onShortcut(...)>` dispatch.
- Custom widget registry (`register_widget`) for Ratatui `Sparkline`, `BarChart`, `Gauge`, `Table`, and `Canvas`.
- Full `TestBackend` rendering support for deterministic terminal UI tests.

## Checking `.yuai` views against `tui.port.json`

```bash
yuai check ./src/Main.yuai --port-manifest ../yuai-target-ratatui/tui.port.json --targets tui
```
