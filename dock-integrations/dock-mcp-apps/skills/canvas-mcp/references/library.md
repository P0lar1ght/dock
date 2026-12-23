# Logos and system-design stamps (`canvas_library` & `stamp`)

People, animals and everyday things are **not** stamps: use `{ "actor": … }` and `{ "prop": … }` (topic `cast`); they
move, feel and speak. Stamps are 48 still, curated Excalidraw drawings for what has a fixed look: software logos
(`logo/*`), system-design components (`sys/*`) and architecture shapes (`arch/*`).

## Finding one

- `canvas_library({ "query": "redis cache" })`: matching stamps, people and things, with a word on each.
- `canvas_library({ "category": "logos", "preview": true })`: also attaches labelled catalog pictures.
- `canvas_library({ "category": "props" })` (or `roles`, `poses`, `moods`, `states`, `backdrops`, `fx`, `motions`,
  `emotes`): the full list of names.

## Using one

Each stamp is a **single entity** addressed by its `id`: arrows (`from` / `to`), `place`, `align`, `update` (moves), `delete`
and cues (`pulse`, `point`, `send`, `camera`) all take that `id`; `canvas_read` shows it as one line.

```json
{ "type": "stamp", "stamp": "logo/redis", "id": "cache", "text": "Redis", "x": 100, "y": 180 }
```

Leave out `width` / `height` for the natural size, or give one of them to scale. In `canvas_graph` stamps, actors and props
mix freely:

```json
{
  "nodes": [
    { "id": "u", "actor": "me", "text": "User" },
    { "id": "lb", "stamp": "sys/load-balancer", "text": "ALB" },
    { "id": "k8s", "stamp": "logo/kubernetes", "text": "API Cluster" },
    { "id": "cache", "stamp": "logo/redis", "text": "Redis" },
    { "id": "db", "prop": "database", "text": "Primary DB" }
  ],
  "edges": [
    { "from": "u", "to": "lb", "text": "HTTPS" },
    { "from": "lb", "to": "k8s" },
    { "from": "k8s", "to": "cache", "text": "GET" },
    { "from": "k8s", "to": "db", "text": "SQL" }
  ]
}
```
