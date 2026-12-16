# Stepped, narrated drawing (`canvas_run_steps`)

`canvas_run_steps { steps, page? }` applies every step atomically (any error changes nothing) and records
a timeline the canvas plays back: captions from `say`, each action at its moment, the camera following.
The final board stays fully editable. The result says roughly how long playback takes.

## Steps

```json
{ "say": "One to three sentences, written as they should sound.", "do": [], "pause": 0.5 }
```

| Field | |
| --- | --- |
| `say` | The narration: shown as a caption, read aloud when the viewer turns on the voice. English, Chinese or mixed. Optional (a silent step). |
| `do` | The actions, in the order they happen. May be left out when the step only talks. |
| `pause` | Seconds of stillness after the step (0–10). End the last step on about 1. |
| `duration` | For a silent step: how long it lasts (0–30 s). |

A step lasts as long as its sentences take to say (about 4 syllables a second; one Chinese character is one
syllable) or as long as its actions take, whichever is longer.

## Timing an action

Every action may carry, beside its op:

| Field | |
| --- | --- |
| `at` | A word or short phrase copied from this step's `say`: the action starts when the caption reaches it. Or a number: seconds from the start of the step. Without `at`, the action starts when the previous one ends. |
| `duration` | Seconds the animation takes (0–30). Each op has a sensible default; `0` switches instantly. |
| `enter` | How added things appear: `draw` (default: shapes drag out, lines grow, text is typed, labels typed after their box), `fade`, or `none` (just there — use for context the viewer already knows). |

`at` phrases must appear in `say` **in the order they are spoken**; matching ignores case and punctuation. A
phrase that is not found (or comes before the previous one) does not fail the call: the action runs right after
the previous one, and the result says which `at` missed.
Actions with the same `at` start together. Name both ends before the arrow between them: "the client sends a
request to the server" cannot draw the request at "sends" — the server is not there yet.

## Ops

Write an action as `{ "op": "edit", ... }`, or let the key name the op: `{ "add": ... }`, `{ "update": ... }`,
`{ "delete": [...] }` are `edit`; `{ "nodes": ... }` is `graph`; `{ "html": ... }` is `html`; `{ "send": ... }`, `{ "pulse": ... }`,
`{ "point": ... }`, `{ "camera": ... }`, `{ "focus": ... }`, `{ "move": ... }` are cues.

Scene ops (same arguments as `canvas_edit` and its `ops`):
- `edit`: `clear?`, `delete?` (ids), `update?` (objects with `id`; `id` may be a list), `add?` (objects). A single
  object is accepted where a list is expected.
- `graph`: `nodes`, `edges?`, `layout?` (`layered` | `layered_lr` | `row` | `column` | `grid`), `columns?`, `gap_x?`, `gap_y?`
- `style`, `layer`, `align`, `distribute`, `layout`, `place`, `fit_text`, `duplicate`, `group`
- `html`: an HTML card, same fields as `canvas_html` (a whole `html`, `data`, `title`, position — no
  `old_string`): reveal a dashboard, or change its numbers on cue.

`update` animates: positions, sizes, `opacity`, colours and `strokeWidth` tween; `dx` / `dy` move relative to
where a shape is; `text` and `fontSize` change; a plot's `p` makes its curve move; a formula's `tex` swaps the
formula. Arrows attached to a moved shape follow it.

## Cues (change nothing on the board)

| Cue | |
| --- | --- |
| `{ "pulse": "id" }` or `{ "pulse": ["a", "b"] }` | The shape swells and settles: "this one changed / answers". |
| `{ "point": "id" }`, `{ "point": [x, y] }`, `{ "point": ["plot", 2.5] }` | A laser pointer circles it: "this one". |
| `{ "send": { "along": "arrowId" } }` | A glowing dot runs along the arrow: a request, a message, a signal. `along` may be a list of arrow ids (dots run at once), or points. `color`, `reverse: true` (runs end → start, for a reply). Legacy `from` + `to` finds the arrow between them. |
| `{ "move": "id", "along": "arrowId" }` | The shape **itself** travels: its centre goes from where it is along the arrow / line / points and stays at the end. `span: [0.2, 0.6]` travels only that part; `reverse: true`. |
| `{ "camera": { "fit": ["a", "b"], "padding": 80 } }` | Moves the view to those shapes. `{ "fit": "all" }` or `"camera": "reset"` shows everything; `{ "x", "y", "width", "height"? }` shows that area. Use it to start a new scene or to zoom in on a detail. |
| `{ "focus": ["a", "b"] }` | Like `camera.fit` (kept for older scripts). |

`durationMs` on a cue is still accepted; prefer `duration` in seconds.

## Example: a request and its reply

```json
{
  "steps": [
    { "say": "Your browser asks a resolver where example.com lives.", "do": [
      { "at": "browser", "add": { "type": "stamp", "stamp": "logo/browser", "id": "browser", "x": 80, "y": 200, "text": "Browser" } },
      { "at": "resolver", "add": { "type": "stamp", "stamp": "sys/dns", "id": "dns", "x": 560, "y": 220, "text": "Resolver" } },
      { "at": "where", "add": { "type": "arrow", "id": "ask", "from": "browser", "to": "dns", "text": "example.com?", "fontSize": 24 } },
      { "at": "lives", "send": { "along": "ask", "color": "blue" } }
    ] },
    { "say": "It answers with an address, so the browser can reach the site itself.", "do": [
      { "at": "address", "send": { "along": "ask", "color": "green", "reverse": true } },
      { "at": "address", "add": { "type": "text", "id": "ip", "x": 380, "y": 330, "text": "93.184.216.34", "textAlign": "center", "fontSize": 28, "color": "green" } },
      { "at": "site", "add": { "type": "stamp", "stamp": "sys/web-app", "id": "site", "x": 1020, "y": 190, "text": "example.com" } },
      { "add": { "type": "arrow", "id": "go", "from": "browser", "to": "site", "color": "green" } },
      { "at": "itself", "send": { "along": "go", "color": "green" } }
    ], "pause": 1 }
  ]
}
```

## How playback looks

- While you are still writing the call, the board sketches translucent drafts and lists the steps.
- When the result arrives, the run plays from the board as it was before the call: captions at the bottom,
  each action at its `at`, the camera framing what the step is about (a `camera` / `focus` cue overrides it).
- The viewer can pause, scrub, jump to a step, change speed (0.5×–2×), turn on the voice (browser speech reads
  each `say`; the picture waits for the voice), export an MP4, or jump straight to the editable board.
- Only the latest run is kept for replay.
