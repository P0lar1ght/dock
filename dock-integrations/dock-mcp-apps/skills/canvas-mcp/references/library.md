# Built-in Stamp Library (`canvas_library` & `stamp`)

Dock Canvas ships 57 curated hand-drawn Excalidraw components across 4 categories (System Design `sys/*`, Software & Infra Logos `logo/*`, Architecture Shapes `arch/*`, and Stick Figures `person/*`). These stamps match the user's right-hand Library drawer 1:1.

## Discovery & Visual Inspection

1. Search or list stamps without polluting the canvas:
   - `canvas_library({ "query": "redis cache" })` — returns matching stamp IDs, default dimensions, whether `text` replaces an embedded label or adds a caption below, and visual descriptions.
   - `canvas_library({ "category": "logos", "preview": true })` — also attaches crisp, ID-labeled catalog PNG image(s) so you can inspect the exact hand-drawn look before placing stamps.

## Inserting & Connecting Stamps

Each stamp acts as a **single logical entity** addressed by its `id`:
- A transparent bounding proxy shape owns `id` and groups all child sub-elements together.
- `canvas_graph` arrows (`from`/`to`), `place`, `align`, `layer`, `delete`, `update` (x/y move), and director cues (`focus`/`pulse`/`point`/`send`) all work directly on that `id`!
- `canvas_read` automatically collapses the internal strokes of a stamp into a single readable line (`stamp[<stamp_id>]`).

### In `canvas_edit` or `canvas_run_steps`:
```json
{ "type": "stamp", "stamp": "person/user", "id": "client", "text": "Mobile User", "x": 100, "y": 180 }
```
Tip: omit `width`/`height` for natural proportions, or supply only `width` (or `height`) to scale proportionally.

### In `canvas_graph`:
```json
{
  "nodes": [
    { "id": "u", "stamp": "person/user", "text": "User" },
    { "id": "lb", "stamp": "sys/load-balancer", "text": "ALB" },
    { "id": "k8s", "stamp": "logo/kubernetes", "text": "API Cluster" },
    { "id": "cache", "stamp": "logo/redis", "text": "Redis" },
    { "id": "db", "stamp": "sys/relational-db", "text": "Primary DB" }
  ],
  "edges": [
    { "from": "u", "to": "lb", "text": "HTTPS" },
    { "from": "lb", "to": "k8s" },
    { "from": "k8s", "to": "cache", "text": "GET" },
    { "from": "k8s", "to": "db", "text": "SQL" }
  ]
}
```
