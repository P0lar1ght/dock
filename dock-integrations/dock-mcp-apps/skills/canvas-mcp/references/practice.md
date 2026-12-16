# Practice: explaining with the canvas

A canvas explanation is one voice and one picture that grows with it. These rules come from research on
learning from narrated pictures, from how long people keep watching, and from review practice. (Adapted from
the Drawcast guide, MIT.)

## Three questions first

| Question | It decides |
| --- | --- |
| Who watches, and what is new to them? | What to define, what to draw at once with `enter: "none"` (they already know it), what to leave out. |
| What should they do afterwards: understand, decide, approve? | The order. To understand: question → picture built part by part → takeaway. To decide or approve: conclusion → evidence → risk → what to check. |
| How long do they have? | The length. About 150 English words (or ~250 Chinese characters) a minute; one idea per minute. |

## One picture for the question

| Question | Picture | On the board |
| --- | --- | --- |
| What is it? What are its parts? | The thing itself, labelled | A stamp or an inline SVG `image`, names in `text` beside the parts |
| Where does a request / material go? | A flow | `graph` with `layered_lr`, `send` along each arrow |
| How do the parts of a system connect? | An architecture | `graph` + translucent zones; `camera` into one part and back |
| What happened when? | A timeline | Hidden `axes` as a scale, a baseline, cards placed `on` dates |
| How do two cases differ? | Aligned panels | Same scale, same baseline, same symbols in both |
| How much? What share? | A chart | Bars sized by value, or pie `slice`s |
| How does one thing drive another? | A plot | `axes` + a `fn` curve; move `p`, or `move` a marker along it |
| How does a system change over time? | One evolving scene | Keep the parts; `update` colours / positions as the state changes |
| What changed? | The same picture before and after | Draw the before, then recolour, dash or dim what went away |
| Why is it true? | A derivation | One `math` element updated line by line |

Topic `patterns` has a worked script for each.

## Show it, don't label it

Someone watching with the sound off should still get the idea.

- Draw the things themselves: a person, a laptop, a database, a key, a coin — a stamp or a small SVG picture
  with its name under it. A box with a word in it is the last resort, for parts with no shape of their own.
- Give an abstract idea an everyday picture that behaves the same way: a cache is a shelf by your desk, a
  queue is a line of tickets, public-key encryption is an open padlock anyone can snap shut. Then name the real thing.
- The scene that shows **how it works** needs the picture most. Don't switch to a flowchart of named boxes for
  the mechanism: draw the real thing (cut open if needed) and move what flows through it along its real path,
  changing colour as its state changes.
- Show amounts as sizes and counts (a long road against a short one, a tall bar against a short one), with the
  number beside it.
- Canvas words are names and numbers. If a canvas text reads like a sentence, cut it — the caption already says it.

## Say it as you draw it

- Every sentence changes something visible, and its `at` is the word that names the change. A step that only
  talks looks frozen: merge it, or `point` / `pulse` / recolour what it talks about.
- Name both ends before the arrow between them.
- Put words on what they name: a label on its shape or arrow, not a legend elsewhere.
- Speak to one person: "you" and "we", short sentences, symbols as they are said ("x squared").

## Direct the eye

- One signal per meaning: `point` for "this one", `pulse` for "this changed", `send` for "this travels",
  `move` when the thing itself travels, a colour change for a new state. When everything pulses, nothing stands out.
- Give each kind of thing one colour and keep it. When a thing changes state, change its colour rather than
  adding a note.
- When the story moves on, dim (`opacity` 25–35) or delete what it is done with, so the newest thing is brightest.

## Scenes, like slides

- One idea per scene, usually 3–6 scenes, each built over 1–3 steps.
- At most about 6 things and 12 words of canvas text per scene. When the next idea would add more, start a new scene.
- Don't copy the last scene with new labels: while the story is about the same parts, keep them and change them.
  Start a new scene for a new kind of picture (a chart after a diagram, a close-up, the takeaway).
- Put the next scene beside the last (shift every `x` by about 1500) and move there with
  `{ "at": "<first word of the scene>", "camera": { "fit": [ids of the new scene] } }`. To come back,
  `camera` the earlier ids again.
- Big and calm: labels 24–32, scene titles 36–44, a key number 56 or more. Make the main object large.

## Open and close on the answer

- The first sentence states the point, or the question the explanation answers.
- End on the whole picture: restate the point, `pulse` the parts it rests on, `pause` about 1 second.
- One question per run. Make a second run rather than a longer one.

## Fit the job

| Job | Viewer and goal | What to do |
| --- | --- | --- |
| A concept in a minute | A newcomer, to understand | One idea; name each part as it is drawn; skip edge cases. |
| A code change / pull request | Reviewers, to approve | Open with what changed and why. Draw the touched parts at once (`enter: "none"`), the change in a contrasting colour, dash or dim what it replaces. Real identifiers in `fontFamily: "code"`. End on the risk and what to check. |
| An architecture or protocol | Engineers, to understand | Introduce components in the order a request meets them; `send` each message; `camera` into one component, then back. |
| An algorithm | Learners, to follow and predict | A small concrete input; `move` the data itself; say the invariant while it is on screen. |
| A derivation | Students, to see why | State the result first; one transformation per sentence (update `tex`); colour a term and what it stands for alike. |
| Data | Someone deciding | Lead with the finding; reveal values in the order of the argument; the key number large. |

## Review against the plan

Fix every layout hint the result reports, then check: each step adds one idea, nothing on the board goes
unmentioned, each `at` sits on the word that names its drawing, and the last step shows the picture the
explanation ends on.
