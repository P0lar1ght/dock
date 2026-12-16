# Colour and style

Pass `"color": "<name>"` on shapes in `edit`, `graph` (`nodes` / `edges`), `style`, or `run_steps` actions. It sets
a matching stroke + fill pair; explicit `stroke` or `fill` overrides either.

| Name | Stroke | Fill | Typical meaning |
|---|---|---|---|
| `blue` | `#1971c2` | `#a5d8ff` | Client / input / the thing the story follows |
| `violet` (alias `purple`) | `#7048e8` | `#d0bfff` | Compute / service / logic |
| `green` | `#2f9e44` | `#b2f2bb` | Success / output / the new version |
| `teal` | `#0c8599` | `#c3fae8` | Storage / state |
| `orange` | `#f08c00` | `#ffd8a8` | Queue / cache / waiting |
| `yellow` | `#f59f00` | `#fff3bf` | Note / decision / highlight |
| `red` | `#e03131` | `#ffc9c9` | Error / risk / the slow path |
| `pink` | `#c2255c` | `#fcc2d7` | External / accent |
| `gray` | `#495057` | `#e9ecef` | Neutral / context / done with |
| `black` | `#1e1e1e` | `transparent` | Sketch / monochrome |

- Give each kind of thing one colour and keep it. When a thing changes state, change its colour.
- Cue colours (`send.color`) take the same names.
- Text contrast: nothing lighter than `#757575` on white.
- Avoid emoji in canvas text (the handwriting font falls back inconsistently); type symbols (`→ ≤ × ½`) directly.

## Background zones

Rectangle slightly larger than its group, `"color": "blue"` (or gray / violet), `"opacity": 35`,
`"strokeWidth": 1`, `"roundness": "round"`, then `{ "op": "layer", "ids": ["zone"], "to": "back" }` (works in the
same call, before the board has drawn anything). Extra fills for zones: `#dbe4ff`, `#e5dbff`, `#d3f9d8`.

## Dark boards

The board follows the user's theme. When the user asks for a dark drawing on a light board:
- Backdrop: a large rectangle (`width: 8000, height: 6000`, fill `#1e1e2e`, stroke `transparent`, `strokeWidth: 0`), sent to the back.
- Fills: `#1e3a5f` (blue), `#2d1b69` (violet), `#1a4d2e` (green), `#1a4d4d` (teal), `#5c3d1a` (orange), `#5c1a1a` (red).
- Strokes and text: `#e5e5e5` primary, `#a0a0a0` muted, accents `#4a9eed`, `#8b5cf6`, `#22c55e`, `#f59e0b`.

## Other style fields

`fillStyle` (`solid` / `hachure` / `cross-hatch` / `zigzag`), `strokeStyle` (`solid` / `dashed` / `dotted` —
dashed for optional, planned or replaced paths), `strokeWidth` (1 / 2 / 4), `roughness` (0 clean for charts and
technical drawings, 1 hand-drawn, 2 sketchy), `roundness` (`round` for cards, `sharp` for tables and grids).
UML lifelines: `type: "arrow"`, `strokeStyle: "dashed"`, `endArrowhead: "none"`, `stroke: "#868e96"`.
