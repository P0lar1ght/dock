# Elements

Add elements with `canvas_edit { add: [...] }` or `{ "add": ... }` inside `canvas_run_steps`. Give
every element you will refer to later a short `id`. Unknown fields are reported back, never silently dropped.
`x`, `y` are the top-left corner (canvas units, y grows downward); leave them out and the shape goes to free
space right of the existing content.

## People and things

| Type | Fields |
| --- | --- |
| `actor` | `{ "actor": "dev" }`: `x`, `y` (where the feet are), `size`, `pose`, `mood`, `hold`, `emote`, `label`, `look`, `flip` |
| `prop` | `{ "prop": "server" }`: `x`, `y` (the middle of its bottom edge), `size`, `state`, `level` (0–1), `text`, `mood` (a face), `color`, `label` |

They stand and act like in a performance, also on the open board. `beside` / `above` / `below`: an id, instead of
coordinates. Arrows attach to them; `update { "id", "pose": "cheer" }` changes them. All names: topic `cast`.

## Shapes and text

| Type | Fields |
| --- | --- |
| `rectangle`, `ellipse`, `diamond` | `x`, `y`, `width` (180), `height` (80), `text` (a label typed in the middle, wraps to the width), `fontSize`, `fontFamily` |
| `text` | `x`, `y`, `text` (a real line break in the string starts a new line — in JSON that is one escape, `"a\nb"`; a doubled `\\n` arrives as backslash + n and is drawn as those two characters), `fontSize` (20), `fontFamily`, `textAlign` |
| `stamp` | `stamp` (e.g. `"sys/relational-db"`, `"logo/redis"`), `x`, `y`, `width` or `height` (keeps proportions), `text` (its caption), `fontSize` (caption size, default 16). See topic `library`. |

- `textAlign: "center"` makes a text's `x` its middle, `"right"` its right edge — place titles and numbers
  without knowing how wide they will be.
- `fontFamily`: `hand` (default handwriting, covers Chinese), `normal`, `code` (monospace, for identifiers).
- `on` instead of `x`/`y` centres a new shape on a point: `"on": ["slot"]` (the centre of shape `slot`),
  `"on": [640, 360]`, `"on": ["loss", 2.5]` (a point of a plot), `"on": ["scale", 2010, 3]` (a reading on axes).

## Arrows and lines

| Type | Fields |
| --- | --- |
| `arrow` | `from`, `to` (a shape id, or a point `[x, y]` / reference), `via` (points it passes through), `text` (label on the middle), `fontSize`, `startArrowhead` / `endArrowhead` (`arrow`, `triangle`, `bar`, `dot`, `none`) |
| `line` | `points` (canvas coordinates or references, when you give no `x`/`y`), or a plot (`fn`, below) |

- An arrow between two shape ids starts and ends at their outlines and routes around shapes in between.
  It stays attached: move a shape and its arrows follow.
- A closed `line` (last point = first) with a `fill` / `color` is a filled polygon.
- Lines are for roads, pipes, baselines, leaders; use `arrow` for anything that means "goes to".

## Pictures: inline SVG

```json
{ "type": "image", "id": "key", "x": 120, "y": 200, "width": 140,
  "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 50'><path d='M38 25h56M78 25v14M90 25v10' stroke='#f08c00' stroke-width='6' stroke-linecap='round'/><circle cx='22' cy='25' r='16' fill='#fff3bf' stroke='#f08c00' stroke-width='4'/></svg>" }
```

Draw what is not in the cast — a cell, a fridge cut open, a circuit — as a small SVG: a
`viewBox` and a few `rect` / `circle` / `ellipse` / `path` shapes, strokes about 4 units, palette colours
(blue `#a5d8ff`/`#1971c2`, green `#b2f2bb`/`#2f9e44`, yellow `#fff3bf`/`#f08c00`, red `#ffc9c9`/`#e03131`,
violet `#d0bfff`/`#7048e8`, gray `#e9ecef`/`#495057`). Give `width` or `height` and the other follows the
`viewBox`. Up to 200 KB; no `<script>` or `<foreignObject>`. Put the name in a `text` under the picture.

Two pictures of the same thing make a change: put the closed padlock over the open one with `enter: "fade"`.

## Formulas: `math`

```json
{ "type": "math", "id": "sum", "x": 640, "y": 200, "textAlign": "center", "fontSize": 32,
  "tex": "\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}" }
```

- `tex` is LaTeX without `$`; **write every backslash twice** in JSON. AMS environments (`aligned`, `cases`,
  matrices), `\mathbb`, `\text{…}`, `\textcolor{#e03131}{…}` work.
- `fontSize` 28–40 for a formula that is the subject of a step; `color` / `stroke` colours it.
- `update { "id": "sum", "tex": "…" }` swaps in the next line of a derivation (the old formula fades into the new).
- The board typesets it when it is drawn; until then its size is estimated.
- Plain text and labels are not LaTeX: type `α ≤ → x² ½` directly; use `math` when it needs layout.

## Plots: `line` with `fn`

```json
{ "type": "line", "id": "wave", "fn": "sin(x + p)", "p": 0, "domain": [0, 6.283], "range": [-1.2, 1.2],
  "x": 160, "y": 140, "width": 800, "height": 260, "color": "blue" }
```

- `fn` is a function of `x` written as on paper: `x^2 / 4`, `2 sin(x) + 1`, `exp(-x^2)`, `sigmoid(3x)`;
  functions `sin cos tan asin acos atan sinh cosh tanh exp ln log log2 sqrt abs floor ceil round sign sigmoid relu`,
  constants `pi`, `e`.
- `domain` is the x values the box spans left → right; `range` the y values bottom → top (default: as far as the
  curve goes). Points outside `range` are not drawn (the curve breaks there).
- A parameter `p` makes the curve change: set its start, then `update { "id": "wave", "p": 3.14 }` — the
  curve morphs through the values.
- A point of the curve is `["wave", 2.5]`: use it in `on`, `points`, `from` / `to`, `point`, `move.along`.
  Two points of the same plot in a row (`[["loss", -2], ["loss", 0]]`) follow the curve between them.

## Axes

```json
{ "type": "axes", "id": "scale", "x": 140, "y": 120, "width": 800, "height": 320,
  "domain": [0, 10], "range": [0, 100], "xTicks": [0, 5, 10], "yTicks": [50, 100],
  "xLabel": "time (s)", "yLabel": "speed" }
```

Clean axes with ticks and labels, as one shape. Give a plot the same box, `domain` and `range` to draw on it.
`["scale", 5, 50]` is the canvas point of that reading. `opacity: 0` hides the axes but keeps the scale for
placing things (a timeline). Move the axes and its ticks move with it.

## Pie slices

```json
{ "type": "slice", "id": "sales", "center": [400, 320], "radius": 180, "share": 75, "color": "blue", "text": "Sales\n75%" }
{ "type": "slice", "id": "support", "after": "sales", "share": 25, "color": "teal", "text": "Support\n25%" }
```

`share` is a percentage; `start` (percent, clockwise from 12 o'clock, default 0) places the first slice; `after`
starts where that slice ends, on the same circle. Start with a gray 100% slice to show the unallocated part.

## Style (any element)

| Field | Values |
| --- | --- |
| `color` | `blue` `violet` `green` `teal` `orange` `yellow` `red` `pink` `gray` `black` — sets stroke + fill as a pair |
| `stroke`, `fill` | `#rrggbb` or `transparent` (override `color`) |
| `fillStyle` | `solid` (default) `hachure` `cross-hatch` `zigzag` |
| `strokeWidth` | 1 thin, 2 normal, 4 bold |
| `strokeStyle` | `solid` `dashed` `dotted` |
| `roughness` | 0 clean, 1 hand-drawn (default), 2 sketchy |
| `opacity` | 0–100 (35 for background zones; 25–40 to dim what the story is done with) |
| `roundness` | `round`, `sharp`, `proportional` |
| `angle` | radians, clockwise |

## Updating

`update` takes the same fields plus `dx` / `dy` (relative move). `id` may be a list to apply one change to
several shapes. Plots take `p`, `fn`, `domain`, `range`; formulas take `tex`.
