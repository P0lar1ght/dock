# HTML cards

A card is a self-contained web page that lives on the canvas as an element: a dashboard, a chart, a KPI panel,
a table, a report, a calculator, a UI prototype. It sits beside the diagram it belongs to (arrows can point at
it, `canvas_edit` `ops` place and lay it out like any shape), and the user can click into it, or open it to
fill the panel and use it like an app.

Use a card when the answer is numbers, rows, interaction or an interface. Use the board (shapes, stamps,
`canvas_run_steps`) when the answer is structure: what connects to what, what happens in which order.

## Make one

```json
{ "id": "sales", "title": "Sales by region", "x": 80, "y": 80, "width": 720, "height": 440,
  "data": { "regions": ["North", "South", "East", "West"], "q1": [120, 90, 150, 80] },
  "html": "<!doctype html><html><head><style>html,body{height:100%;margin:0}body{display:flex;flex-direction:column;box-sizing:border-box;padding:16px;font:14px system-ui}#box{flex:1;min-height:0}</style></head><body><div id=box><canvas id=c></canvas></div><script src=\"dock:lib/chart.js\"></script><script>let chart;function draw(d){if(!d)return;chart&&chart.destroy();chart=new Chart(c,{type:'bar',data:{labels:d.regions,datasets:[{label:'Q1',data:d.q1,backgroundColor:'#4dabf7'}]},options:{maintainAspectRatio:false}})}draw(dock.data);dock.onData(draw)</script></body></html>" }
```

Those are the arguments of `canvas_html { id?, title, html, data?, x?, y?, width?, height?, on?, open? }`;
`open: "full"` shows it filling the panel right away. Default size 720×480 in the next free spot. In a
`canvas_run_steps` step the same object is an `html` action (`{ "op": "html", ... }`, with `at` / `enter`).
`canvas_html` is the only way to create or change a card's content; `canvas_edit` only moves, resizes and
restyles it.

## In a narrated build

A card can appear on cue and change its numbers on cue inside `canvas_run_steps`:

```json
{
  "steps": [
    { "say": "The shop sends every order to the warehouse.", "do": [
      { "at": "shop", "add": { "type": "rectangle", "id": "shop", "x": 80, "y": 120, "width": 200, "height": 90, "text": "Shop", "color": "blue", "fontSize": 28 } },
      { "at": "warehouse", "add": { "type": "rectangle", "id": "wh", "x": 520, "y": 120, "width": 240, "height": 90, "text": "Warehouse", "color": "green", "fontSize": 28 } },
      { "at": "warehouse", "add": { "type": "arrow", "id": "orders", "from": "shop", "to": "wh", "text": "orders", "fontSize": 22 } }
    ] },
    { "say": "A live dashboard counts how many arrive each hour.", "do": [
      { "at": "dashboard", "op": "html", "id": "rate", "title": "Orders per hour", "x": 80, "y": 300, "width": 680, "height": 360,
        "data": { "hours": ["9", "10", "11"], "orders": [40, 65, 52] },
        "html": "<!doctype html><html><head><style>html,body{height:100%;margin:0}body{display:flex;flex-direction:column;box-sizing:border-box;padding:12px;font:14px system-ui}#box{flex:1;min-height:0}</style></head><body><div id=box><canvas id=c></canvas></div><script src=\"dock:lib/chart.js\"></script><script>let ch;function draw(d){if(!d)return;ch&&ch.destroy();ch=new Chart(c,{type:'line',data:{labels:d.hours,datasets:[{label:'orders',data:d.orders}]},options:{maintainAspectRatio:false}})}draw(dock.data);dock.onData(draw)</script></body></html>" }
    ] },
    { "say": "At noon the numbers jump.", "do": [
      { "at": "jump", "op": "html", "id": "rate", "data": { "hours": ["9", "10", "11", "12"], "orders": [40, 65, 52, 120] } },
      { "at": "jump", "pulse": "rate" }
    ], "pause": 1 }
  ]
}
```

## Change one

| Call | Effect |
| --- | --- |
| `canvas_html { id, old_string, new_string, note }` | Patch the latest HTML: `old_string` must occur exactly once. New version. Prefer this. |
| `canvas_html { id, html, note }` | Rewrite the whole page. New version. |
| `canvas_html { id, title }` | Rename. |
| `canvas_html { id, data }` | Replace the data. No new version; the open page re-renders through `dock.onData`. |
| `canvas_html { id, open: "full" }` | Just show it, filling the panel (nothing changes). |
| `canvas_read { card: id, version? }` | The HTML, the data (including what the user changed in the page) and the version history. |
| `canvas_edit { update: [{ id, x, y, width, height }] }` | Move / resize, like any shape. |

Every HTML change is a version with a one-line `note`; the user can look at old versions and roll back.

## Inside the page

- **Data lives in `data`, not in the HTML.** Render from `window.dock.data` and re-render in `dock.onData(fn)`.
  Then new numbers are one `canvas_html { id, data }` call, not a rewrite.
- `dock.setData(obj)` saves what the user changed (a form, a checklist, a slider); you read it with
  `canvas_read { card }`.
- `dock.send(text)` offers the user a message to send you ("Explain the spike in March"); they confirm it.
- **Chart.js 4 offline:** `<script src="dock:lib/chart.js"></script>`, global `Chart`.
- Other libraries from a CDN: `cdn.jsdelivr.net`, `unpkg.com`, `cdnjs.cloudflare.com`, `esm.sh`
  (scripts, styles, fonts, images, `fetch`). Nothing else is reachable — no other sites, no user files, no
  Dock. Put pictures in as inline SVG or `data:` URLs.
- `localStorage` works only in memory (lost on reload); keep state in `dock.setData`.
- Uncaught errors, resources the sandbox blocked, and data the user changed reach you in the next step's
  context (with the line number in the version, `vN.html line L`); the user can also press a button to send
  an error to you. Fix with `canvas_html { id, old_string, new_string }`.
- See the result: the UI `snapshot` view tool draws cards as they look (a picture of the page).

## Good cards

- One card, one job: a KPI strip, a chart with its filter, a table with search. Several cards beat one giant
  page — the board can show them side by side and connect them to the diagram.
- Fit the box: design for the card's size (default 720×480), `body { margin: 0 }`, no fixed 1200 px layouts.
  When it opens full-panel it gets more room; use relative widths. A Chart.js chart with
  `maintainAspectRatio: false` takes its container's height: give the container one (`flex: 1` in a full-height
  body, as in the examples), or the chart comes out 150 px tall.
- Readable on light and dark boards: give the page its own background.
- Label the units, say where the numbers came from, show the time of the data.
