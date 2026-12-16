# Diagram patterns and worked scripts

Choose the pattern by the relationship the viewer needs to see; one subject can need different patterns for
different questions. Ask `canvas_guide { "topics": ["<name>"] }` for one, or read on. Every script here is a
complete `canvas_run_steps` argument that draws on an empty page without layout hints.

| Topic | Questions it fits |
| --- | --- |
| `flow` | Where does a support ticket go after I submit it? How does a browser find a website? |
| `architecture` | How do the services of this app fit together? Where does the cache sit? |
| `timeline` | How did AI develop? When did these releases ship? |
| `comparison` | How do two loans differ? Why is one sort faster than another? |
| `before-after` | What does this change do to the request path? |
| `chart` | What share of the budget goes where? How do travel times compare? |
| `plot` | How does demand respond to price? How does gradient descent find the minimum? |
| `derivation` | Why does the formula hold? How do I isolate x? |
| `algorithm` | How does binary search narrow the field? |
| `code-change` | What does this pull request change, and what should reviewers check? |

## flow

Where does a support ticket go after I submit it? Lay the stages out left to right with `graph`
(`layered_lr`), then `send` along each hand-off as it is named. A reply that comes back takes its own path.

```json
{
  "steps": [
    { "say": "A ticket you submit passes through three hands before anyone answers it.", "do": [
      { "at": "ticket", "op": "graph", "layout": "layered_lr", "nodes": [
        { "id": "you", "stamp": "person/user", "text": "You" },
        { "id": "form", "text": "Help form", "color": "blue", "fontSize": 24 },
        { "id": "bot", "text": "Triage bot", "color": "violet", "fontSize": 24 },
        { "id": "queue", "stamp": "sys/message-queue", "text": "Billing queue" },
        { "id": "agent", "stamp": "person/girl", "text": "Agent" }
      ], "edges": [
        { "id": "e1", "from": "you", "to": "form" },
        { "id": "e2", "from": "form", "to": "bot" },
        { "id": "e3", "from": "bot", "to": "queue" },
        { "id": "e4", "from": "queue", "to": "agent" }
      ] }
    ] },
    { "say": "The form records it, a bot sorts it, and it waits in the billing queue.", "do": [
      { "at": "form", "send": { "along": "e1", "color": "blue" } },
      { "at": "bot", "send": { "along": "e2", "color": "blue" } },
      { "at": "sorts", "send": { "along": "e3", "color": "blue" } },
      { "at": "waits", "pulse": "queue" }
    ] },
    { "say": "An agent picks it up and writes back to you directly.", "do": [
      { "at": "picks", "send": { "along": "e4", "color": "green" } },
      { "at": "writes", "add": { "type": "arrow", "id": "reply", "from": "agent", "to": "you", "via": [[1240, 330], [60, 330]], "text": "reply", "fontSize": 24, "color": "green", "strokeStyle": "dashed" } },
      { "at": "you", "send": { "along": "reply", "color": "green" } }
    ], "pause": 1 }
  ]
}
```

## architecture

How do the parts of this app fit together? Introduce components in the order a request meets them, group them
in translucent zones, then zoom into one part and come back.

```json
{
  "steps": [
    { "say": "Requests come in through a load balancer to two app servers.", "do": [
      { "at": "requests", "add": { "type": "stamp", "stamp": "person/user", "id": "user", "x": 60, "y": 260, "text": "Users" } },
      { "at": "load balancer", "add": { "type": "stamp", "stamp": "sys/load-balancer", "id": "lb", "x": 300, "y": 230, "text": "LB" } },
      { "add": { "type": "arrow", "id": "in", "from": "user", "to": "lb" } },
      { "at": "two app servers", "add": [
        { "type": "stamp", "stamp": "sys/app-server", "id": "app1", "x": 560, "y": 120, "text": "App 1" },
        { "type": "stamp", "stamp": "sys/app-server", "id": "app2", "x": 560, "y": 360, "text": "App 2" }
      ] },
      { "add": [
        { "type": "arrow", "id": "a1", "from": "lb", "to": "app1" },
        { "type": "arrow", "id": "a2", "from": "lb", "to": "app2" }
      ] }
    ] },
    { "say": "Both read from one database, with a cache in front of it.", "do": [
      { "at": "database", "add": { "type": "stamp", "stamp": "sys/relational-db", "id": "db", "x": 1100, "y": 230, "text": "Postgres" } },
      { "at": "cache", "add": { "type": "stamp", "stamp": "logo/redis", "id": "cache", "x": 860, "y": 250, "text": "Redis" } },
      { "add": [
        { "type": "arrow", "id": "c1", "from": "app1", "to": "cache" },
        { "type": "arrow", "id": "c2", "from": "app2", "to": "cache" },
        { "type": "arrow", "id": "miss", "from": "cache", "to": "db", "text": "miss", "fontSize": 20, "strokeStyle": "dashed" }
      ] },
      { "enter": "fade", "add": [
        { "type": "rectangle", "id": "zone-app", "x": 520, "y": 80, "width": 230, "height": 470, "color": "violet", "opacity": 30, "strokeWidth": 1, "roundness": "round" },
        { "type": "rectangle", "id": "zone-data", "x": 830, "y": 190, "width": 450, "height": 250, "color": "teal", "opacity": 30, "strokeWidth": 1, "roundness": "round" }
      ] },
      { "op": "layer", "ids": ["zone-app", "zone-data"], "to": "back" }
    ] },
    { "say": "Look closer at the cache: most reads stop there.", "do": [
      { "at": "closer", "camera": { "fit": ["cache", "db"], "padding": 120 } },
      { "at": "most reads", "send": { "along": ["c1", "c2"], "color": "teal" } },
      { "at": "stop", "pulse": "cache" }
    ] },
    { "say": "So the database only sees the misses.", "do": [
      { "at": "database", "camera": { "fit": "all" } },
      { "at": "misses", "send": { "along": "miss", "color": "orange" } }
    ], "pause": 1 }
  ]
}
```

## timeline

How did AI develop? Keep one baseline visible and hang each event card on its date. A hidden `axes` element
is the scale; cards sit `on` readings and a leader joins card and date.

```json
{
  "steps": [
    { "say": "The line runs from 1950 to today.", "do": [
      { "enter": "none", "add": { "type": "axes", "id": "time", "x": 100, "y": 120, "width": 1000, "height": 400, "domain": [1950, 2030], "range": [-2, 2], "opacity": 0 } },
      { "at": "line", "add": { "type": "line", "id": "base", "points": [["time", 1950, 0], ["time", 2030, 0]], "strokeWidth": 3, "color": "gray", "roughness": 0 } }
    ] },
    { "say": "In 1956 a workshop at Dartmouth gave the field its name.", "do": [
      { "at": "1956", "add": [
        { "type": "line", "id": "lead-56", "points": [["time", 1956, 0], ["time", 1956, 0.6]], "color": "gray", "roughness": 0 },
        { "type": "rectangle", "id": "card-56", "on": ["time", 1956, 1.1], "width": 200, "height": 90, "text": "1956\nDartmouth", "fontSize": 24, "color": "teal" }
      ] }
    ] },
    { "say": "In 1997 Deep Blue beat the world chess champion.", "do": [
      { "at": "1997", "add": [
        { "type": "line", "id": "lead-97", "points": [["time", 1997, 0], ["time", 1997, -0.6]], "color": "gray", "roughness": 0 },
        { "type": "rectangle", "id": "card-97", "on": ["time", 1997, -1.1], "width": 200, "height": 90, "text": "1997\nDeep Blue", "fontSize": 24, "color": "teal" }
      ] }
    ] },
    { "say": "In 2012 deep learning won ImageNet, and in 2022 ChatGPT brought it to everyone.", "do": [
      { "at": "2012", "add": [
        { "type": "line", "id": "lead-12", "points": [["time", 2012, 0], ["time", 2012, 0.6]], "color": "gray", "roughness": 0 },
        { "type": "rectangle", "id": "card-12", "on": ["time", 2012, 1.1], "width": 200, "height": 90, "text": "2012\nImageNet", "fontSize": 24, "color": "violet" }
      ] },
      { "at": "2022", "add": [
        { "type": "line", "id": "lead-22", "points": [["time", 2022, 0], ["time", 2022, -0.6]], "color": "gray", "roughness": 0 },
        { "type": "rectangle", "id": "card-22", "on": ["time", 2022, -1.1], "width": 200, "height": 90, "text": "2022\nChatGPT", "fontSize": 24, "color": "violet" }
      ] }
    ], "pause": 1 }
  ]
}
```

For overlapping eras, draw spans as rectangles between two readings on parallel lanes of the same scale.

## comparison

How do two cases differ? Two panels, the same scale and the same baseline, so the eye compares like with like.

```json
{
  "steps": [
    { "say": "Two loans of the same amount, over the same ten years.", "do": [
      { "enter": "none", "add": [
        { "type": "line", "id": "floor", "points": [[100, 520], [1100, 520]], "color": "gray", "roughness": 0 },
        { "type": "text", "id": "t-a", "x": 350, "y": 540, "text": "Loan A · 4%", "textAlign": "center", "fontSize": 28 },
        { "type": "text", "id": "t-b", "x": 850, "y": 540, "text": "Loan B · 7%", "textAlign": "center", "fontSize": 28 }
      ] }
    ] },
    { "say": "Loan A costs about twenty-two thousand in interest.", "do": [
      { "at": "costs", "add": { "type": "rectangle", "id": "bar-a", "x": 270, "y": 300, "width": 160, "height": 220, "color": "blue" } },
      { "at": "twenty-two", "add": { "type": "text", "id": "v-a", "x": 350, "y": 250, "text": "22k", "textAlign": "center", "fontSize": 36 } }
    ] },
    { "say": "Loan B costs almost forty thousand, nearly twice as much.", "do": [
      { "at": "costs", "add": { "type": "rectangle", "id": "bar-b", "x": 770, "y": 120, "width": 160, "height": 400, "color": "red" } },
      { "at": "forty", "add": { "type": "text", "id": "v-b", "x": 850, "y": 70, "text": "39k", "textAlign": "center", "fontSize": 36 } },
      { "at": "twice", "pulse": "bar-b" }
    ], "pause": 1 }
  ]
}
```

## before-after

What does this change do? Draw the before, then change the same picture: recolour what is new, dash or dim
what went away.

```json
{
  "steps": [
    { "say": "Today every search request goes straight to the database.", "do": [
      { "enter": "none", "add": [
        { "type": "stamp", "stamp": "sys/web-app", "id": "api", "x": 80, "y": 200, "text": "Search API" },
        { "type": "stamp", "stamp": "sys/relational-db", "id": "db", "x": 900, "y": 190, "text": "Database" }
      ] },
      { "at": "straight", "add": { "type": "arrow", "id": "direct", "from": "api", "to": "db", "text": "every query", "fontSize": 24 } },
      { "at": "database", "send": { "along": "direct", "color": "red" } }
    ] },
    { "say": "The change puts a search index in between.", "do": [
      { "at": "index", "add": { "type": "stamp", "stamp": "sys/document-db", "id": "index", "x": 500, "y": 400, "text": "Search index" } },
      { "at": "between", "add": [
        { "type": "arrow", "id": "to-index", "from": "api", "to": "index", "color": "green" },
        { "type": "arrow", "id": "sync", "from": "db", "to": "index", "text": "sync", "fontSize": 20, "color": "green", "strokeStyle": "dashed" }
      ] },
      { "duration": 0.6, "update": { "id": "direct", "opacity": 25, "strokeStyle": "dashed" } }
    ] },
    { "say": "Now queries hit the index, and the database only feeds it.", "do": [
      { "at": "queries", "send": { "along": "to-index", "color": "green" } },
      { "at": "feeds", "send": { "along": "sync", "color": "teal" } }
    ], "pause": 1 }
  ]
}
```

## chart

What share goes where? Reveal pie slices in the order of the argument. Start from a gray whole when the parts
are being carved out of it.

```json
{
  "steps": [
    { "say": "Here is where each dollar of the budget goes.", "do": [
      { "enter": "none", "add": { "type": "slice", "id": "whole", "center": [460, 330], "radius": 220, "share": 100, "color": "gray" } },
      { "add": { "type": "text", "id": "title", "x": 460, "y": 40, "text": "Budget", "textAlign": "center", "fontSize": 40 } }
    ] },
    { "say": "Salaries take sixty percent.", "do": [
      { "at": "salaries", "add": { "type": "slice", "id": "pay", "after": "whole", "share": 60, "color": "blue", "text": "Salaries\n60%", "fontSize": 26 } }
    ] },
    { "say": "Rent is a quarter, and the rest is everything else.", "do": [
      { "at": "rent", "add": { "type": "slice", "id": "rent", "after": "pay", "share": 25, "color": "orange", "text": "Rent\n25%", "fontSize": 26 } },
      { "at": "rest", "add": { "type": "slice", "id": "other", "after": "rent", "share": 15, "color": "teal", "text": "Other\n15%", "fontSize": 22 } }
    ], "pause": 1 }
  ]
}
```

For amounts, bars sized by value on a shared baseline (see `comparison`) read better than a pie with many slices.

## plot

How does one value drive another? Axes, the curve, and something that moves on it. A marker rolls down the
curve with `move` along two points of the plot; a parameter `p` makes the curve itself change.

```json
{
  "steps": [
    { "say": "The loss is a bowl: high on the sides, lowest in the middle.", "do": [
      { "enter": "none", "add": { "type": "axes", "id": "ax", "x": 160, "y": 120, "width": 800, "height": 360, "domain": [-3, 3], "range": [0, 2.5], "xTicks": [-3, 0, 3], "yTicks": [1, 2], "xLabel": "weight", "yLabel": "loss", "fontSize": 22 } },
      { "at": "bowl", "add": { "type": "line", "id": "loss", "fn": "x^2 / 4", "domain": [-3, 3], "range": [0, 2.5], "x": 160, "y": 120, "width": 800, "height": 360, "color": "blue" } }
    ] },
    { "say": "Gradient descent starts high and rolls downhill to the minimum.", "do": [
      { "at": "starts", "add": { "type": "ellipse", "id": "ball", "on": ["loss", -2.6], "width": 28, "height": 28, "color": "red" } },
      { "at": "rolls", "duration": 2, "move": "ball", "along": [["loss", -2.6], ["loss", 0]] },
      { "at": "minimum", "point": ["loss", 0] }
    ] },
    { "say": "Shift the data, and the whole bowl moves with it.", "do": [
      { "at": "shift", "duration": 1.5, "update": { "id": "loss", "fn": "(x - p)^2 / 4", "p": 1 } }
    ], "pause": 1 }
  ]
}
```

## derivation

Why is it true? One formula, updated line by line, each line said as it changes. State the result first.

```json
{
  "steps": [
    { "say": "Adding one to a hundred gives five thousand and fifty. Here is why.", "do": [
      { "at": "adding", "add": { "type": "math", "id": "eq", "x": 640, "y": 220, "textAlign": "center", "fontSize": 40, "tex": "1 + 2 + \\dots + 100 = 5050" } }
    ] },
    { "say": "Write the sum forwards and backwards, one under the other.", "do": [
      { "at": "forwards", "update": { "id": "eq", "tex": "\\begin{aligned} S &= 1 + 2 + \\dots + 100 \\\\ S &= 100 + 99 + \\dots + 1 \\end{aligned}" } }
    ] },
    { "say": "Each column adds up to a hundred and one, and there are a hundred columns.", "do": [
      { "at": "column", "update": { "id": "eq", "tex": "2S = \\underbrace{101 + 101 + \\dots + 101}_{100}" } }
    ] },
    { "say": "So twice the sum is ten thousand one hundred, and the sum is half of that.", "do": [
      { "at": "half", "update": { "id": "eq", "tex": "S = \\frac{100 \\cdot 101}{2} = \\textcolor{#2f9e44}{5050}", "fontSize": 44 } }
    ], "pause": 1 }
  ]
}
```

## algorithm

How does binary search narrow the field? A small concrete input, the data itself, and a pointer that moves.

```json
{
  "steps": [
    { "say": "We look for 23 in seven sorted numbers.", "do": [
      { "at": "seven", "op": "graph", "layout": "row", "gap_x": 16, "nodes": [
        { "id": "n0", "text": "2", "width": 90, "height": 90, "fontSize": 32 },
        { "id": "n1", "text": "5", "width": 90, "height": 90, "fontSize": 32 },
        { "id": "n2", "text": "8", "width": 90, "height": 90, "fontSize": 32 },
        { "id": "n3", "text": "12", "width": 90, "height": 90, "fontSize": 32 },
        { "id": "n4", "text": "16", "width": 90, "height": 90, "fontSize": 32 },
        { "id": "n5", "text": "23", "width": 90, "height": 90, "fontSize": 32 },
        { "id": "n6", "text": "38", "width": 90, "height": 90, "fontSize": 32 }
      ] }
    ] },
    { "say": "Check the middle: twelve is too small, so the left half is out.", "do": [
      { "at": "middle", "point": "n3" },
      { "at": "small", "update": { "id": "n3", "color": "red" } },
      { "at": "left half", "update": { "id": ["n0", "n1", "n2", "n3"], "opacity": 25 } }
    ] },
    { "say": "The middle of what is left is twenty-three, and we are done.", "do": [
      { "at": "middle", "point": "n5" },
      { "at": "twenty-three", "update": { "id": "n5", "color": "green" } },
      { "at": "done", "pulse": "n5" }
    ], "pause": 1 }
  ]
}
```

## code-change

What does this pull request change? Draw the parts it touches at once, draw the change in a contrasting colour,
dim what it replaces, and end on the risk.

```json
{
  "steps": [
    { "say": "This change takes welcome emails off the signup request, so signing up no longer waits for the mailer.", "do": [
      { "enter": "none", "add": [
        { "type": "rectangle", "id": "signup", "x": 100, "y": 150, "width": 240, "height": 90, "text": "signup()", "fontFamily": "code", "fontSize": 26, "color": "gray" },
        { "type": "rectangle", "id": "mailer", "x": 900, "y": 150, "width": 240, "height": 90, "text": "Mailer", "fontFamily": "code", "fontSize": 26, "color": "gray" },
        { "type": "arrow", "id": "call", "from": "signup", "to": "mailer", "text": "send_welcome()", "fontFamily": "code", "fontSize": 22 }
      ] },
      { "at": "waits", "send": { "along": "call", "color": "red" } }
    ] },
    { "say": "Now signup puts a job on a queue and returns, and a worker calls the mailer.", "do": [
      { "at": "queue", "add": { "type": "rectangle", "id": "jobs", "x": 380, "y": 380, "width": 240, "height": 90, "text": "email_jobs", "fontFamily": "code", "fontSize": 26, "color": "green" } },
      { "add": { "type": "arrow", "id": "enqueue", "from": "signup", "to": "jobs", "color": "green" } },
      { "at": "returns", "duration": 0.5, "update": { "id": "call", "strokeStyle": "dashed", "opacity": 30 } },
      { "at": "worker", "add": { "type": "rectangle", "id": "worker", "x": 700, "y": 380, "width": 240, "height": 90, "text": "EmailWorker", "fontFamily": "code", "fontSize": 26, "color": "green" } },
      { "add": [
        { "type": "arrow", "id": "take", "from": "jobs", "to": "worker", "color": "green" },
        { "type": "arrow", "id": "deliver", "from": "worker", "to": "mailer", "color": "green" }
      ] },
      { "at": "calls", "send": { "along": ["enqueue", "take", "deliver"], "color": "green" } }
    ] },
    { "say": "To review: if the mailer is down, the worker retries three times, then raises an alert.", "do": [
      { "at": "retries", "pulse": "worker" },
      { "add": { "type": "text", "id": "risk", "x": 820, "y": 500, "text": "3 retries, then alert", "textAlign": "center", "fontSize": 24, "color": "red" } }
    ], "pause": 1 }
  ]
}
```
