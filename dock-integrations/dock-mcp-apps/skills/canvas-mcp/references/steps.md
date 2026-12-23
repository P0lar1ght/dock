# `canvas_run_steps` in full

`canvas_run_steps { steps, append?, page? }` applies every step atomically (any error changes nothing) and records a
performance the canvas plays back: captions and voice from `say`, each action at its word, a narrator on stage, the
camera following. The final board stays fully editable. `append: true` continues the last run (one call per chapter of
a long piece). All names (roles, poses, moods, things, backdrops, effects): topic `cast`.

## Steps

```json
{ "scene": "office", "say": "One or two short sentences, written as they should sound.", "who": "id", "do": [], "pause": 0.5 }
```

| Field | |
| --- | --- |
| `scene` | Where it plays: a backdrop name, or `{ "id", "title", "backdrop", "transition" }`. Later steps stay there until the next `scene`. Naming the `id` again goes back to it, with everybody still standing where they were. `transition`: `page` (default, a page turn), `pan`, `wipe`, `iris`, `fade`, `cut`. `title` is the chapter name in the player. Leave `scene` out altogether to work on the open board |
| `say` | The caption, read aloud when there is a voice. English, Chinese or mixed. Leave it out for a silent step |
| `who` | The id of the person or thing (with a `mood`) who says it: speech bubble, moving mouth, their own voice. They may enter or leave during the same step. Pick someone who is in this scene; from anywhere else the line becomes a caption (or goes to the one person here with the same role). Without `who` the narrator speaks |
| `host` | What the narrator does: `false` hides them, or a pose / `{ "pose", "mood" }`. Left out, they walk to what they talk about, draw, point, and put on a face that fits the sentence |
| `do` | The actions, in the order they happen |
| `pause` | Seconds of stillness after the step (0–10). About 1 at the very end |
| `duration` | For a silent step: how long it lasts (0–30 s) |

A step lasts as long as its sentences take to say (about 4 syllables a second; one Chinese character is one) or as long
as its actions take, whichever is longer.

## Where things stand

Each scene is its own stage of **1600 × 900**; coordinates in it start at its top-left corner. Rather than counting, use:

- `pos`: a column `far-left` `left` `mid-left` `center` `mid-right` `right` `far-right`, and a height `floor` (default for
  people and things: feet on the ground), `lower`, `middle`, `upper`, `top`. `"right top"`, `"center upper"`. For text and
  shapes the default height is the middle.
- `beside` / `above` / `below`: an id (`side: "left"`, `gap`). `on`: the centre of an id or a point.
- `x`, `y` (people and things: where the feet are; other shapes: top-left corner), when you need it exact.

Without any of these a new thing takes a free spot. Keep `top` free for titles, and air above whoever speaks.

## Timing an action

| Field | |
| --- | --- |
| `at` | A word or short phrase copied from this step's `say`: the action happens when it is said. Or seconds from the start of the step (`0`). Without it, the action follows the previous one |
| `duration` | Seconds the action takes (0–30). Each has a sensible default; `0` = at once |
| `enter` | How something new appears: `draw` (default: drawn by hand; people and things sketch themselves in), `pop`, `drop` (falls and lands), `grow`, `fly`, `walk` (from the wings), `fade`, `none` (already there) |
| `exit` | How a deleted thing leaves: `erase`, `pop`, `poof`, `fly`, `walk`, `fade` |

`at` words must come in the order they are spoken; case and punctuation don't matter. A word that is not found does not
fail the call: the action follows the previous one, and the result says which `at` missed. Same `at` = together.

## Actions

The key names the action; `{ "op": "…" }` works too.

**Put on stage**

| Action | |
| --- | --- |
| `{ "actor": "dev", "id", "pos", "pose", "mood", "hold", "emote", "label", "size" }` | A person (or animal, robot, ghost, bug …) |
| `{ "prop": "server", "id", "pos", "state", "level", "text", "mood", "label", "size" }` | A thing. `mood` gives it a face |
| `{ "title": "…", "sub": "…" }` | A big heading with a hand-drawn underline |
| `{ "text": "…", "pos", "fontSize" }` | Words. 40–64 on a stage |
| `{ "add": [shapes] }` / one shape with its `type` | Anything from topic `elements`: boxes, arrows, stamps, formulas, plots, SVG |
| `{ "nodes": [...], "edges": [...], "layout": "layered_lr" }` | A laid-out diagram; nodes may be `actor` / `prop` / `stamp` |
| `{ "op": "html", ... }` | An HTML card, same fields as `canvas_html` |

**Act**

| Action | |
| --- | --- |
| `{ "act": "id", "pose", "mood", "hold", "emote" }` | A person changes: a new pose clears the old mood. For things: `state`, `level`, `text`, `mood`, `color` |
| `{ "move": "id", "to": "right" \| "id" \| [x, y], "how": "run" }` | Walks there (`walk` `run` `jump` `fly` `slide` `sneak`); to an id = beside it. `dx` / `dy`: relative (a rocket: `"dy": -700, "how": "fly"`) |
| `{ "move": "id", "along": "arrowId" }` | Travels along a line, an arrow or points (`span`, `reverse`) |
| `{ "motion": "jump", "id" }` | A gesture that ends where it began: `shake`, `nod`, `spin`, `tada`, `tremble` … |
| `{ "exit": "id", "how": "walk" }` | Leaves the stage. `{ "clear": true }` empties this scene |

**Show**

| Action | |
| --- | --- |
| `{ "send": { "from": "a", "to": "b" }, "as": "letter" }` | Throws a thing from one to the other (`as`: any prop, or `{ "prop", "text", "color", "mood" }` — a blue star and a red star tell two things apart) |
| `{ "send": { "along": "arrowId" }, "color", "reverse" }` | A glowing dot (or `as` a thing) runs along the arrow; `along` may be a list |
| `{ "bubble": "id", "text" \| "prop", "style" }` | An extra bubble: `speech`, `thought`, `shout`, `whisper`. A `prop` in a thought = what they are thinking of |
| `{ "fx": "confetti", "id" }` | An effect on somebody, at a `pos`, or over the whole stage |
| `{ "mark": "id", "how": "circle" }` | Drawn on by hand: `circle` `underline` `cross` `check` `highlight` `box` `strike` |
| `{ "point": "id" }` | A pointer circles it: "this one" |
| `{ "pulse": "id" }` | Swells and settles: "this changed" |
| `{ "camera": { "fit": ["a", "b"] } }` | Close-up; `"camera": "reset"` = everything |

**Change shapes**: `{ "update": { "id", … } }`, `{ "delete": ["id"] }` and the layout ops (`align`, `place`, `style`,
`layer`, `distribute`, `layout`, `fit_text`, `duplicate`, `group`) as in `canvas_edit`. Updates animate: positions, sizes,
colours and `opacity` tween, a plot's `p` moves its curve, a formula's `tex` turns into the next line, arrows follow what
they are attached to.

## Example: a request and its reply

```json
{
  "steps": [
    { "scene": { "backdrop": "city", "title": "Where does it live?" },
      "say": "Your browser wants to visit example.com, but it has no idea where that is.", "do": [
      { "prop": "browser", "id": "b", "pos": "left", "mood": "curious", "label": "Browser", "size": 1.2, "at": 0 },
      { "act": "b", "mood": "confused", "at": "no idea" },
      { "motion": "shake", "id": "b", "at": "no idea" }
    ] },
    { "who": "b", "say": "Excuse me, where does example.com live?", "do": [
      { "actor": "detective", "id": "dns", "pos": "right", "pose": "read", "hold": "book", "label": "Resolver", "enter": "walk", "at": 0 }
    ] },
    { "who": "dns", "say": "Let me see. Found it: number 93, Server Street!", "do": [
      { "act": "dns", "pose": "idea", "mood": "star", "at": "Found" },
      { "send": { "from": "dns", "to": "b" }, "as": { "prop": "card", "text": "93" }, "at": "number" },
      { "act": "b", "mood": "joy", "at": "Street" }
    ], "pause": 1 }
  ]
}
```

## How playback looks

- While you are still writing the call, the steps you have finished are already playing; when the player catches up with
  you, the narrator thinks aloud until the next step is there.
- Without `say` / `scene` (a plain edit), the narrator inks the shapes in one by one instead.
- The viewer can pause, scrub, jump to a chapter, change speed, turn on the voice, export an MP4, or go straight to the
  editable board. Scenes stay on the board like the pages of a comic. Only the latest run is kept for replay.
