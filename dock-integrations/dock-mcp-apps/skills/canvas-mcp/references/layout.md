# Layout

**On a stage** (`scene` in `canvas_run_steps`) the frame is always 1600 × 900: place with `pos` / `beside`, keep the top
150 free for titles, leave the outer 40 empty, and give every speaker about 180 above the head for the bubble. The rest of
this page is about diagrams on the open board.

The canvas panel is usually 600–1000 px wide and fits the drawing into it. A scene that is 1200 units wide
is drawn at roughly half size, so plan every scene as a frame of about **1200 × 700** units and keep text large.

## Sizes and spacing

- `fontSize`: labels and names 24–32, arrow labels 20–28, scene titles 36–44, a key number 56+. The default 20
  reads small once the scene is fitted to the panel.
- A shape must be wide enough for its label: about 0.6 × fontSize per Latin letter and 1 × fontSize per Chinese
  character, plus 20 of padding. Ellipses hold about 70 % of their width, diamonds about 50 %. The op
  `{ "op": "fit_text", "ids": [...] }` (in `canvas_edit` `ops`) resizes a box to its label.
- Leave about 40 between separate shapes; at least 16. Leave 20 between a picture and its name.
- A shape that contains other shapes should not have a centred label (it would sit on top of them): put a
  `text` near its top instead.
- Prefer `graph` for anything with edges: it spaces nodes by their real sizes and routes edges around nodes.
- `align`, `distribute`, `layout` (grid), `place` (beside another shape) fix positions without arithmetic.

## Zones

A background zone is a rectangle slightly larger than its group, `color` gray / blue / violet, `opacity` 30–35,
`strokeWidth` 1, `roundness: "round"`, sent to the back with `{ "op": "layer", "ids": ["zone"], "to": "back" }`.
Shapes fully inside a zone are fine; a shape that pokes out of it is reported.

## Scenes and camera

- In `canvas_run_steps`, start a new `scene` for a new idea: it gets its own stage and the camera goes there.
  `{ "camera": { "fit": [...] } }` moves in on a detail, `{ "camera": "reset" }` back out.
- Without camera cues, playback frames each step on what it draws, zooming out only as far as stays readable.

## Layout hints

After every edit the server measures what it can and reports `版面提示` (text) and `warnings`
(`structuredContent`). They do not block the change — fix them with another call:

Hints you can fix by measuring (overlaps, too close, a label that does not fit, a doubled escape) come with `fix`: the
`canvas_edit` arguments that fix it (a `dx` / `dy` move, a `fit_text` op, or an `update` that turns a literal backslash + n / t in a text into a real line break / tab). Send them as they are, or merge
several into one call; the others need a judgement (reroute, move something else).

| Hint | Fix |
| --- | --- |
| A and B partly overlap | Move one clear, or put one fully inside the other |
| Texts cover each other | Move one, or shorten it |
| A and B are only N apart | Spread them (about 40) or `distribute` them |
| A's label needs N lines and does not fit | Widen / heighten the shape (op `fit_text`) or shorten the label |
| Arrow runs through C (not one of its ends) | Move C, or route the arrow with `via` points |
| Line / arrow runs through a text | Move the text beside it, about 20 away |
| Arrows A and B cross | Move shapes so they don't, or route one with `via` |
| The arrow's label is longer than the arrow | Move the ends apart, or put the words beside the arrow as `text` |
| A's text has a literal backslash + n / t | Escape once: send a real line break / tab (the `update` in `fix`). Ignore it when the backslash is meant to be drawn (code, regex); LaTeX commands like `\nabla` and an even run like `\\n` are not flagged; slice and axes labels are not checked |
