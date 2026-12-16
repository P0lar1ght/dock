---
name: canvas-mcp
description: Playbook for Dock Canvas via MCP — stepped, narrated, animated Excalidraw diagrams (`canvas_run_steps`), auto-laid-out topologies (`canvas_graph`), hand-drawn stamps, inline SVG pictures, LaTeX formulas, function plots, and interactive HTML cards (dashboards, charts, tables, UI prototypes) on the same board (`canvas_html`).
---

# Dock Canvas

Dock Canvas is a **persistent, shared infinite board** with two kinds of things on it, side by side:

- **Structure** — diagrams, architecture, flowcharts, sketches drawn on Excalidraw (`canvas_edit`,
  `canvas_graph`, `canvas_run_steps`).
- **Interactive pages** — HTML cards: dashboards, charts, tables, reports, mini tools, UI prototypes
  (`canvas_html`). A card is an element on the board (connect arrows to it, place it beside the
  diagram it explains); the user opens it to fill the panel. Topic `cards`.

You and the user work on the same board; every change is saved per project, drafts stream in while you are
still writing the call, and the user can take over and edit at any time. When you explain something, the board **plays it back like a short film**: each step's
`say` becomes a caption (and can be read aloud), and each drawing appears on the word that names it — shapes are
dragged out, arrows grow, text is typed, things move along paths, the camera follows. The viewer can pause,
seek, change speed and export an MP4.

## Tools

| Tool | For |
| --- | --- |
| `canvas_read` | The board as text (`overview`, `ids`, `related`), `find` shapes, `card` → a card's HTML and data |
| `canvas_edit` | Add / update / delete shapes, then `ops`: align, distribute, layout, place, style, layer, group, fit_text, duplicate, graph |
| `canvas_graph` | A node-and-edge diagram laid out for you |
| `canvas_run_steps` | A narrated build that plays back like a short film |
| `canvas_html` | HTML cards: create, patch, new data, open full-panel |
| `canvas_pages` / `canvas_library` / `canvas_guide` | Tabs / hand-drawn stamps / this playbook |

## Workflow

1. **Look first** on an existing board: `canvas_read` (`overview: true` on big boards, `find` to locate shapes).
2. **Explaining? Use `canvas_run_steps`.** Plan 3–6 scenes, each answering one question. Write each
   step's `say` as it should sound, and tie each drawing to the word that names it with `at`.
3. **Numbers, tables, live controls or a UI mock-up? Make a card** with `canvas_html` (data in `data`,
   refreshed with `canvas_html { id, data }`), next to the diagram it belongs to. Don't draw charts with boxes.
4. **Topologies: don't guess coordinates.** Use `{ "op": "graph", "nodes": [...], "edges": [...] }`; edges
   route around obstacles.
5. **Fix the layout hints.** Results list `版面提示` / `structuredContent.warnings` (overlaps, labels that do
   not fit, arrows through shapes or text, crossings); measurable ones carry a `fix` — `canvas_edit` arguments you
   can send as they are. Fix them before you hand the board over.
6. **Check the pixels** with the UI `snapshot` view tool (`app_canvas__snapshot` in Dock) when the panel is open.

## Explaining well (short version — read topic `practice`)

- **Open on the answer.** The first sentence states the point.
- **Pick the picture for the question:** a flow for something that travels, aligned panels to compare, a
  timeline for dates, a chart for amounts, a plot for how one value drives another, the same picture changing
  for before/after. Topic `patterns` lists worked scripts.
- **Draw each thing as it is said.** Put `at` on the word that names it. Name both ends before the arrow.
- **Show it, don't label it.** Draw the thing (a stamp, or a small inline SVG `image`), not a box with its
  name. Canvas text is for names and numbers; captions carry the sentences.
- **One signal, one meaning:** `point` = "this one", `pulse` = "this changed", `send` = "this travels",
  `move` = the thing itself travels, a colour change = a new state.
- **Make every step change something visible.** Dim (`opacity`) or remove what the story is done with.
- **Scenes, like slides.** About 6 things and 12 words of canvas text per scene. Start the next scene beside
  the last (`x + 1500`) and move there with `{ "camera": { "fit": [...] } }` on the word that starts it.
- **Big and calm:** labels `fontSize` 24–32, scene titles 36–44, a key number 56+.
- **End on the picture:** come back to the main drawing, `pulse` what matters, add a `pause`.

## Example

```json
{
  "steps": [
    { "say": "Without a cache, every page load asks the database across the network.", "do": [
      { "at": "page load", "add": { "type": "stamp", "stamp": "logo/browser", "id": "app", "x": 80, "y": 220, "text": "Your app" } },
      { "at": "database", "add": { "type": "stamp", "stamp": "sys/relational-db", "id": "db", "x": 900, "y": 200, "text": "Database" } },
      { "at": "network", "add": { "type": "arrow", "id": "slow", "from": "app", "to": "db", "text": "200 ms", "fontSize": 28, "color": "red" } }
    ] },
    { "say": "Every request travels the whole way there and back.", "do": [
      { "at": "travels", "send": { "along": "slow", "color": "red" } },
      { "at": "back", "send": { "along": "slow", "color": "red", "reverse": true } }
    ] },
    { "say": "A cache keeps recent answers right beside the app.", "do": [
      { "at": "cache", "add": { "type": "stamp", "stamp": "sys/cache", "id": "cache", "x": 480, "y": 440, "text": "Cache" } },
      { "at": "beside", "add": { "type": "arrow", "id": "fast", "from": "app", "to": "cache", "text": "5 ms", "fontSize": 28, "color": "green" } },
      { "duration": 0.6, "update": { "id": "slow", "opacity": 30 } }
    ] },
    { "say": "Now most answers come back forty times faster.", "do": [
      { "at": "answers", "send": { "along": "fast", "color": "green" } },
      { "at": "forty", "pulse": "cache" },
      { "add": { "type": "text", "id": "big", "x": 640, "y": 660, "text": "40× faster", "textAlign": "center", "fontSize": 48, "color": "green" } }
    ], "pause": 1 }
  ]
}
```

## Topics

Call `canvas_guide { "topics": [...] }` (or read the `skill://canvas-mcp/references/*.md` resources).

| Topic | Use it for |
| --- | --- |
| `cards` | Interactive HTML cards: `canvas_html`, the `window.dock` bridge, offline Chart.js, versions, what the sandbox allows |
| `steps` | `canvas_run_steps` in full: `say`, `at`, `duration`, `enter`, `pause`; ops; cues `focus` / `camera` / `pulse` / `point` / `send` / `move`; how playback is timed |
| `elements` | Every element type and field: shapes, text, arrows (`from`/`to`/`via`), stamps, inline SVG `image`, `math` (LaTeX), plots (`fn`), pie `slice`, `axes`, coordinate references (`on`, `["plot", x]`) |
| `practice` | How to plan an explanation: who watches, what to draw for which question, scenes, directing the eye |
| `patterns` | Index of worked scripts; ask for one by name: `flow`, `architecture`, `timeline`, `comparison`, `before-after`, `chart`, `plot`, `derivation`, `algorithm`, `code-change` |
| `layout` | Spacing, label sizes, zones, scenes and camera, what each layout hint means |
| `palette` | Semantic colours, background zones, dark mode |
| `library` | The 57 built-in hand-drawn stamps (`canvas_library`) |
| `full` | Everything above |
