# From a topic to a finished video

The user says a topic; you hand back an MP4 they would post. You are the researcher, writer, director and cast.
Don't ask how they want it: decide, make it, deliver it. (Ask only when the topic itself is ambiguous.)

## 1. Know it, then boil it down

- Get the facts right first: read the code, the docs, the web if you have it. Numbers in a film look like facts.
- True for some is not true for all. Before a line says "no", "never", "always" or "every", think of the exception; if
  there is one, say "most" or name the kind you mean ("this kind of vaccine only carries the poster").
- Finish this sentence: *"After watching, they can say: …"* One sentence. That is the film; cut everything else.
- Pick the viewer: someone clever who has never heard of it.

## 2. Find the picture

One everyday situation that **behaves the same way**, used from start to end. The parts must map one to one, and so
must the problem:

| Topic | Picture |
| --- | --- |
| DNS | A detective with the town's address book |
| Cache | A shelf by your desk against a library across town |
| Load balancer | A head waiter seating guests |
| Message queue | A conveyor belt with parcels waiting |
| Public-key encryption | An open padlock anyone can snap shut, one key that opens it |
| Git branch | Two versions of the same story, then glued together |
| Vaccine | A "wanted" poster shown to the guards before the thief arrives |
| Inflation | The same basket, a bigger pile of coins every year |
| Attention in a transformer | A class where everyone may ask everyone else one question |

Say where the picture stops being true if someone could be misled. If the thing itself is visible (a heart, an
engine, a sort), show the thing, cut open; no metaphor.

## 3. Shape it

60–120 seconds, 12–20 steps, 4–6 scenes. One minute is about 150 English words or 240 Chinese characters.

| Part | Seconds | What happens |
| --- | --- | --- |
| Hook | 0–8 | A person in a situation the viewer knows, and a question or a surprise. No "Today we will learn" |
| Title | with the hook | `{ "title": …, "sub": … }` once, in the first scene |
| Trouble | 10–20 | Why the obvious way fails. Someone suffers from it: this is what makes people stay |
| How it works | 30–70 | One scene per step of the mechanism, each answering one question. The turning point gets the best picture |
| Pay-off | 10 | The same person, the same place as in the hook (`"scene": "home"` again), now it works |
| Last line | 5 | The one sentence, or a joke that contains it. Then `pause: 1` |

## 4. Write what is said

- Spoken, not written. Read it aloud in your head. 1–2 sentences a step; 8–20 Chinese characters or 6–14 words each.
- Give the lines to the characters (`who`): a question, a shout, an excuse. A third of the steps or more. The narrator
  explains what the characters cannot.
- Concrete beats abstract: "two hundred parcels" not "a high volume of requests".
- The voice reads what you write. Write abbreviations the way they should sound (`D N S`, `H T T P S`: the caption shows
  them joined), and only symbols a person would say aloud.
- One language per film: the user's. Board text in the same language.
- Leave holes for the picture: "And then…" with a crash is better than a sentence about the crash.

## 5. Direct it

- **Two or three things happen in every step**, each on its word: something arrives, someone reacts, something moves.
  A step where nothing moves reads as a frozen video.
- **Action first, reaction second.** Server catches fire (`fx: fire`, `mood: dizzy`), then the dev's face (`pose: panic`).
- **Give things a `mood`** when they matter: a sad database, a smug bug. Then they can speak.
- **Entrances carry meaning**: people `walk` in, trouble `drop`s, ideas `pop`, magic `grow`s, messages `fly`.
- **Throw, don't draw arrows**: `send … as` a letter / key / package shows who gives what to whom.
- **Space**: people stand on the floor; keep `top` free for titles and big words; a speaker needs air above the head for
  the bubble. Don't put two things on the same `pos`; use `far-left … far-right`. `size` 1.3–1.6 for the star of a scene.
- **Different place, different backdrop.** Never the same backdrop for two different places. `paper` when a diagram, a
  formula or a chart is the subject: then let the narrator draw it. `night` and `space` are truly dark: a change of
  light is a change of mood. Backdrops bring their own sun, moon or Earth; add yours only when it acts (theirs steps aside).
- **Change the shot**: `{ "camera": { "fit": ["id"] } }` for a face or a detail, back out with the next scene.
- **One big moment**: `boom`, `confetti`, `fireworks`, `wipe` / `iris` transitions once or twice, not every scene.
- **`color` works on everything**: a red sun, a blue atom, a server that turns red. Change it with `act` when the state changes.
- **Numbers become sizes**: piles of `coins` with `level`, a `gauge`, a tall bar against a short one, a long run against a step.

## 6. Preview, fix, render

1. `canvas_run_steps { "steps": [chapter 1] }`, then `{ "append": true, "steps": [chapter 2] }` … Fix the hints
   by sending the whole script again with the same ids: that replaces the last telling, no need to clear anything.
   `版面提示` = something is hard to see. `演出提示` = nobody is acting: who should speak, which steps have an empty
   stage, where the picture stands still. A film with `演出提示` left in it is a slide show; rewrite those steps first.
2. `canvas_film { "preview": true }`: one frame per step. Look at each frame and ask: *what is happening here?* If you
   cannot tell without the caption, the step needs a better picture. `"steps": [4, 5]` gives several frames of those.
3. Check: nobody covers anybody, nothing cut off at the edge, faces fit the words, no empty stage, big words readable.
4. `canvas_film { "music": "curious" }` (`bright` upbeat, `calm` serious or sad, `curious` how things work, `none`). It
   returns after ~50 s with the progress: call again with the same arguments until it gives the path.
5. Tell the user where the file is, how long it is, and in one line what it tells. Offer nothing they have to plan.

## A complete script

Topic given: "how do vaccines work".

```json
{
  "steps": [
    { "scene": { "id": "town", "backdrop": "village", "title": "A quiet town" },
      "say": "This little town is your body. The guard is your immune system. And tonight, someone is coming.", "do": [
      { "prop": "house", "id": "home", "pos": "left", "state": "on", "size": 1.3, "at": 0 },
      { "actor": "police", "id": "guard", "pos": "center", "pose": "stand", "label": "Guard", "enter": "walk", "at": "guard" },
      { "actor": "virus", "id": "v", "pos": "far-right", "pose": "sneak", "mood": "smug", "label": "Virus", "enter": "grow", "at": "someone" },
      { "title": "How a vaccine works", "at": "coming" }
    ] },
    { "who": "v", "say": "Evening, officer. Just passing through!", "do": [
      { "move": "v", "to": "mid-right", "how": "walk", "at": "passing" },
      { "act": "guard", "pose": "scratch", "mood": "confused", "emote": "?", "at": "through" }
    ] },
    { "say": "The guard has never seen this face. By the time he understands, the house is on fire.", "do": [
      { "act": "v", "pose": "dance", "mood": "silly", "at": "never" },
      { "fx": "fire", "id": "home", "duration": 4, "at": "fire" },
      { "act": "guard", "pose": "panic", "mood": "scared", "at": "fire" }
    ], "pause": 0.4 },
    { "scene": { "id": "clinic", "backdrop": "lab", "title": "The poster", "transition": "wipe" },
      "say": "A vaccine does something clever. It does not send the thief. It sends his picture.", "do": [
      { "actor": "doctor", "id": "doc", "pos": "left", "pose": "present", "at": 0 },
      { "prop": "syringe", "id": "shot", "beside": "doc", "size": 1.4, "enter": "pop", "at": "vaccine" },
      { "exit": "shot", "how": "poof", "at": "picture" },
      { "prop": "board", "id": "poster", "pos": "right", "text": "WANTED", "size": 1.5, "enter": "drop", "at": "picture" }
    ] },
    { "who": "doc", "say": "Remember this one. Spikes all over. Got it?", "do": [
      { "actor": "police", "id": "g2", "pos": "center", "pose": "read", "hold": "notebook", "enter": "walk", "at": 0 },
      { "mark": "poster", "how": "circle", "at": "Spikes" },
      { "act": "g2", "pose": "salute", "mood": "determined", "at": "Got it" }
    ] },
    { "scene": { "id": "camp", "backdrop": "office", "title": "Training" },
      "say": "So the guards practise, in peace. That is the tired day after your shot.", "do": [
      { "actor": "police", "id": "a", "pos": "left", "pose": "flex", "at": 0 },
      { "actor": "police", "id": "b", "pos": "mid-left", "pose": "jump", "look": { "color": "#74c0fc" }, "at": "guards" },
      { "actor": "me", "id": "you", "pos": "right", "pose": "tired", "hold": "tea", "label": "You", "at": "tired" },
      { "prop": "thermometer", "id": "temp", "beside": "you", "level": 0.7, "enter": "pop", "at": "shot" }
    ] },
    { "scene": "town", "say": "Months later, the thief comes back.", "do": [
      { "act": "guard", "pose": "cross", "mood": "calm", "at": 0 },
      { "act": "v", "pose": "sneak", "mood": "smug", "at": "thief" }
    ] },
    { "who": "guard", "say": "You! I know that face!", "do": [
      { "act": "guard", "pose": "point", "mood": "determined", "at": 0 },
      { "motion": "recoil", "id": "v", "at": "know" },
      { "act": "v", "pose": "panic", "mood": "shocked", "at": "face" }
    ] },
    { "say": "Gone before he touches the door. That is all a vaccine is: a face the guards already know.", "do": [
      { "exit": "v", "how": "poof", "at": "Gone" },
      { "act": "guard", "pose": "hips", "mood": "proud", "at": "door" },
      { "fx": "sparkle", "id": "home", "at": "already" }
    ], "pause": 1 }
  ]
}
```
