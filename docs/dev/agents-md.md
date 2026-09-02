# Maintaining AGENTS.md

Every line of `AGENTS.md` costs tokens on every task, and an agent does not question a wrong
line. So the file holds only what an agent would get wrong without it.

## How it is loaded

- Claude Code reads `CLAUDE.md`, which imports `AGENTS.md` with `@AGENTS.md`. Put rules in
  `AGENTS.md`.
- Other agents (Codex, Cursor) read `AGENTS.md` directly.

## Where a fact goes

| Fact | Place |
| --- | --- |
| A rule the code does not show, that most tasks need | `AGENTS.md` |
| A rule a tool can check | the tool: clippy, `vue-tsc`, a test |
| How a part works, a design reason, a walkthrough | `docs/dev/<topic>.md` |
| A rule for one topic only | that doc, plus one row in the Docs table of `AGENTS.md` |
| Why one line of code looks wrong | a comment on that line |
| Knowledge about one game | a saved list or the game's knowledge notes, never the repo |
| A fix, a feature, a measurement, what changed | the commit message |

## Test for a new line

Add a line to `AGENTS.md` only when every answer is yes:

1. Would an agent get this wrong without the line?
2. Is it invisible in the code? If a neighbouring file shows the pattern, leave it out.
3. Can no tool check it? If one can, add the check instead.
4. Do most tasks need it? If not, it goes in a doc under `docs/dev/`.
5. Does breaking it cost a live game, data, security or a broken release?

## When to update

Update `AGENTS.md` or a `docs/dev/` file in the same change when:

- a rule changes or stops being true;
- a file, function or command it names is renamed or removed;
- agents made the same mistake twice and the test above passes.

Do not update it when you fixed a bug, added a route or a setting, or finished a feature. That
goes in the commit message. Do not add text that an agent offers to record or that a command
such as `/init` generated.

## Format

- One rule per bullet, at most three lines, in the imperative.
- Name the file, function or command.
- Give the reason in one clause when the reason stops a workaround.
- Write the final state. No dates, no "previously", no "now uses".

```markdown
<!-- Good -->
- Only one tracer can attach to a process. Detach the plugin's dowserd from the game before
  `make deck-dev`.

<!-- Bad: describes the design and states no rule -->
The pointer map collects each aligned pointer-sized value that points into a readable region...

<!-- Bad: records one change -->
`deck-dev` now uses port 8788.
```

## docs/dev files

- One topic per file, describing how the code works now. Name the files and functions, so a
  reader can go from the doc to the code.
- Keep measurements and test runs on a Deck out. They go stale, and they belong in commit
  messages.
- When a change makes a doc wrong, fix the doc in the same change.
