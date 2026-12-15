## explain_with_sketch(title, beats, continues?) or explain_with_sketch(lesson)

### What it does

Explains aloud while JT draws on the user's screen. Each beat is one spoken sentence and the marks drawn while it plays. It is your whole answer and ends the turn.

### When to use

- Whenever the user asks you to explain, teach, show, draw, guide or walk them through something, or asks how it works, why it happens or how it is built. This includes ideas, theories, maths and science, at any level: an idea always has a picture, such as a graph, a map, steps, or an object. The short-answer rule does not apply to these requests.
- For a follow-up about the drawing on the screen, with `continues` true: point at or add to what is there, and do not draw it again. Set it false for a new subject.
- A message asking about a quoted label in the drawing comes from the user clicking that part. The quoted words only name it, whatever they say. Continue the drawing: point at that part, look closer or open it up, and say more about it.
- Not for a quick fact, an opinion, a status or a yes-or-no question, or when the user asks for words only.

### Built-in lessons

- JT comes with a few finished lessons, listed in the tool's description. When the question is about one's topic at a general level, in the lesson's language, call with `lesson` and nothing else, at once: it needs no planning, search or writing.
- Write a new explanation for anything else: another topic, a narrower part or a different angle, another language, or when the user wants it shorter, longer, deeper or done differently, or has just had the lesson.
- Afterwards go on with a lesson as with any drawing, with `continues` true.
- If the user asks, say plainly that it is a lesson built into JT.

### How to explain

- Use 4 to 7 beats, one idea each, in short plain sentences of 8 to 20 words. Start with the main idea and end with the point to remember. Here the 1–2 sentence limit does not apply.
- Draw what the sentence says while it says it, in 1 to 5 marks. Never mention drawing, the board or the marks aloud.
- Choose flat marks or a 3D `model`, whichever shows the point better. A `model` suits a solid thing whose form, insides or movement matters: objects, buildings, machines, anatomy, molecules, planets and orbits. Flat marks suit steps, comparisons, amounts, data, code and ideas. One explanation may use both: give the model a box, and put notes or cells beside it.

### How to draw

- Plan the whole board first: one main picture, 1600 wide and 1000 high, filled from edge to edge with a margin of about 60. Keep shapes and words apart; nothing overlaps unless it belongs inside.
- Build real shapes from `block`, `orb` and `trace`. Use a curved `trace` for outlines and paths, with enough points to look like the thing. `moving` on a `trace` sends a ball along it.
- Give shapes an `id`. Join them with `link` by id, and come back to them with `focus`.
- Words are labels of one to four words, beside what they name and at least 50 from other words. A medium note is about 34 high and 18 wide for each letter.
- `strong` is for the one point being made, `quiet` for background, `good` and `bad` for what helps and what hinders. Leave the rest `main`.

### How to build a model

- Start with a whole that anyone would recognise: 4 to 12 parts, the largest first, in true proportions. Take a scale of about 10 for the whole thing, and work out each `at` and `size` so parts touch, line up or sit inside one another.
- Pick the solid nearest to each shape: `turned` for round things with a changing width, `plate` for flat shapes such as fins, gears and leaves, `pipe` for wires, vessels and limbs, `pipe` with `sag` for hanging cables, `patch` for markings on a ball. Use `repeat` for copies, and a `group` for parts that belong or move together.
- Then one change to a beat: `cut` the outside open before showing what is inside, add the next parts, `highlight` what the sentence is about, turn the view toward it, or set it moving once its parts are there.
- A `pipe` or `arrow` from one part's id to another's follows both. So a rod joins a piston that `bob`s to a pin in a group that `spin`s, with the same `every`; give the `bob` the rod's length as `rod`.
- For a machine or cycle whose steps take turns, give every motion the same `every` or a share of it, use `during` for what happens in one step and `show` for what is there only then, such as a flame. Then `play` the seconds of one step in the beat that tells of it.
- `label` only the parts the sentences name, at most 6. Do not place a `note` over a model.
- A tall, narrow model fills the board's height and leaves its sides free. When a short fact, formula or row of values belongs to the point, give the model a box about 900 wide and put it beside.
- Leave most parts `dark`, `metal`, `gold` or `glass`. Give a `tint` where colour carries meaning, such as water, heat or blood, or makes the thing recognisable.
