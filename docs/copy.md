# Copy rules

These cover human-readable text: README, website (`site/`), docs, UI strings, commit
messages and release notes. Code and comments are exempt. The rules follow the unslop
checklist (cursor/plugins, `pstack/skills/unslop`).

Pictures carry the message and text captions them. Machine-written copy gives itself away
by volume: it explains what the reader can see, restates the headline or praises the
product in the abstract.

## Tests for every sentence

- **Delete.** If removing a sentence loses nothing the heading or screenshot gives, cut it.
- **Specific.** Each sentence names a real thing: a file, a slider, a key, a camera, a
  measured number.
- **True.** Every number comes from a measurement and every claimed behavior exists in
  the code. No roadmaps, "coming soon", invented users or quotes.

## Budgets

- README: about 400 words of prose above "Build from source"; no section over about 90.
- Website: about 250 words of prose; headlines of 7 words or fewer; a body of 30 words or
  fewer per section, and several sections with none.

## Patterns to avoid

- Participle tails that add no fact: "…, making it easy to", "…, ensuring".
- Vague attribution: "experts say", "many photographers". Name the source or cut it.
- AI vocabulary: delve, crucial, pivotal, landscape, tapestry, testament, underscore,
  showcase, intricate, leverage, harness, elevate, unlock, empower, streamline, robust,
  powerful, intuitive, seamless, comprehensive, cutting-edge, journey, realm.
- Copula dodges: "serves as", "stands as", "boasts", "features", "offers". Use "is" or
  "has".
- "Not just X, but Y", "not X, Y", "no X, no Y, just Z".
- Lists forced into threes ("Fast. Light. Free.").
- "From X to Y" unless X and Y are ends of a real scale.
- One name per thing, repeated: "Ljós", not "the app", "this tool", "the editor" in turn.
- Dashes as clause glue (em dash, spaced en dash, hyphen) and parentheses standing in for
  them. Ranges such as 0–100 are fine.
- A colon goes before a list or an example, never as a mid-sentence reveal.
- Bold only once per section at most; no bold label that restates its line.
- Sentence-case headings, no emoji, straight quotes.
- Chatbot phrases, praise openers, filler ("in order to", "it's worth noting").
- At most one hedge per paragraph, and only "may".
- Generic closers: "In short", "That's it", "Simple as that".
- Abstract metaphor nouns (paradigm, flywheel, substrate) and figurative verbs where a
  literal one exists. Code doesn't "want" or "know".
- Mood instead of mechanism. Say what it does with a number or a named control.
- One idea per sentence, active voice with a named actor.
- Adverbs (simply, easily, just, truly, actually). Use a stronger verb or a number.
- Plain words: "use", not "utilize" or "leverage".
- Whole sentences with articles and verbs. Spell out arrows and abbreviations in prose.

## Voice

Plain, dry and confident. Second person or imperative; contractions are fine. Write for a
photographer who knows Lightroom or Camera Raw. No fictional "we".

## Review

For each line, apply the three tests and the pattern scan, then count words against the
budget. Grep for `—`, `–` between words, "seamless", "powerful", "simply", "just" and "!".
Rewrite rather than flag.
