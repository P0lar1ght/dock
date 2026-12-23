---
name: canvas-mcp
description: Playbook for Dock Canvas via MCP — hand-drawn people and things that act out an explanation on scenes with backdrops, voice, sound and camera (`canvas_run_steps`), finished narrated MP4 tutorials from a one-line topic (`canvas_film`), auto-laid-out topologies (`canvas_graph`), software logos, LaTeX formulas, function plots, and interactive HTML cards (dashboards, charts, tables, UI prototypes) on the same board (`canvas_html`).
---

# Dock Canvas

Dock Canvas is a **persistent, shared infinite board**. Three kinds of things live on it, side by side:

- **Performances** — `canvas_run_steps`: hand-drawn people and things act out what you say, scene by scene. You are
  on stage too: a small narrator who walks around, draws, reacts. `canvas_film` turns it into a narrated MP4.
- **Structure** — diagrams, architecture, flowcharts, sketches on Excalidraw (`canvas_edit`, `canvas_graph`, or
  inside a performance).
- **Interactive pages** — HTML cards: dashboards, charts, tables, reports, mini tools, UI prototypes
  (`canvas_html`). A card is an element on the board; the user opens it to fill the panel. Topic `cards`.

You and the user work on the same board; every change is saved per project, and the user can take over at any
time. A performance starts playing while you are still writing it, so write it in the order it happens.

## Which tool

| The user wants | Do |
| --- | --- |
| A tutorial, an explainer, "make me a video about X" | Topic `film` first. Then `canvas_run_steps` (one call per chapter, `append: true`), `canvas_film { "preview": true }`, fix, `canvas_film`. Hand over the file. Don't ask them to plan it |
| Something explained in chat | `canvas_run_steps`, 4–10 steps |
| A diagram to keep | `canvas_graph` / `canvas_edit`; don't guess coordinates for things with edges |
| Numbers, tables, controls, a UI mock-up | `canvas_html` (data in `data`) |
| A change to what is there | `canvas_read` first (`overview` on big boards, `find` to locate), then `canvas_edit` |

`canvas_pages` = tabs, `canvas_library` = names of people / things / logos, `canvas_guide` = this playbook.

## A performance in one minute

```json
{
  "steps": [
    { "scene": { "id": "far", "backdrop": "village", "title": "Life without a cache" },
      "say": "Every question means a run to the library, at the far end of town.", "do": [
      { "actor": "me", "id": "you", "pos": "far-left", "label": "Your app", "at": 0 },
      { "prop": "building", "id": "lib", "pos": "far-right", "text": "DB", "label": "Database", "at": "library" },
      { "move": "you", "to": "right", "how": "run", "at": "far end" }
    ] },
    { "who": "you", "say": "Two hundred milliseconds. Again!", "do": [
      { "act": "you", "pose": "tired", "emote": "sweat", "at": 0 },
      { "prop": "stopwatch", "id": "watch", "pos": "mid-left upper", "level": 0.9, "enter": "pop", "at": "Two hundred" }
    ] },
    { "scene": { "id": "near", "backdrop": "room", "title": "With a cache", "transition": "iris" },
      "say": "A cache is a shelf right beside your desk: the answers you keep asking for stay there.", "do": [
      { "actor": "me", "id": "you2", "pos": "mid-left", "label": "Your app", "pose": "think", "at": 0 },
      { "prop": "chest", "id": "shelf", "pos": "mid-right", "level": 1, "label": "Cache", "enter": "drop", "at": "shelf" },
      { "act": "you2", "pose": "idea", "mood": "star", "at": "answers" }
    ] },
    { "say": "Reach out, take it, done. Five milliseconds.", "do": [
      { "send": { "from": "shelf", "to": "you2" }, "as": "document", "at": "take it" },
      { "act": "you2", "pose": "cheer", "mood": "joy", "at": "done" },
      { "text": "40× faster", "id": "big", "pos": "center top", "fontSize": 64, "at": "Five" },
      { "fx": "confetti", "id": "you2", "at": "Five" }
    ], "pause": 1 }
  ]
}
```

What makes it work, and what every script needs:

- **Someone wants something, something is in the way, it gets solved.** Not a list of facts with pictures beside it.
- **One picture for the whole idea** (cache = a shelf by the desk) used all the way through; name the real thing on it.
- **`at` on every action**: the word of `say` it belongs to. Every sentence changes the picture.
- **Feelings.** People react to what just happened: `pose` + `mood`. A thing with a `mood` is a character too.
- **Turn the sound off in your head**: would it still make sense? Then it is right.
- **Few words on the board**: names and numbers. The caption carries the sentence.
- **Change scene** when the place or the question changes, every 2–4 steps. 2–4 characters or things at a time.

Then look at the hints in the result (`版面提示`: hard to see; `演出提示`: nobody is acting): they are measured and
usually right. Fix them and send the script again with the same ids; it replaces the last telling. See the pixels with
`canvas_film { "preview": true }`, or the UI `snapshot` view tool (`app_canvas__snapshot` in Dock) for a diagram.

## Topics

Call `canvas_guide { "topics": [...] }` (or read the `skill://canvas-mcp/references/*.md` resources).

| Topic | Use it for |
| --- | --- |
| `film` | From a one-line topic to a finished video: research, story, script, preview, render. With a complete script |
| `cast` | Every name: people, poses, moods, things, backdrops, effects, motions |
| `steps` | `canvas_run_steps` in full: scenes, positions, `who`, `at`, every action |
| `practice` | How to plan an explanation, which picture for which question, directing the eye |
| `patterns` | Index of worked scripts; ask for one by name: `story`, `dialogue`, `flow`, `architecture`, `timeline`, `comparison`, `before-after`, `chart`, `plot`, `derivation`, `algorithm`, `code-change` |
| `cards` | Interactive HTML cards: `canvas_html`, the `window.dock` bridge, offline Chart.js, versions, what the sandbox allows |
| `elements` | Every element type and field: people and things, shapes, text, arrows, stamps, inline SVG `image`, `math` (LaTeX), plots (`fn`), pie `slice`, `axes`, coordinate references |
| `layout` | Spacing, label sizes, zones, camera, what each layout hint means |
| `palette` | Semantic colours, background zones, dark mode |
| `library` | Software logos and system-design stamps (`canvas_library`) |
| `full` | Everything above |
