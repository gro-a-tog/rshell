# Move all rshell code to rust10x

rshell first adopted rust10x (<https://github.com/rust10x/rust10x>) for new code only (#2). The project owner then chose to restyle the whole codebase, accepting the churn, so that every file follows one professional standard. The restyle lands one rule per pull request: errors, `unwrap`/`expect`, module layout, constructors, tests, then regions. Each pull request turns its rule into a lint or a `scripts/check` check where one exists.

## Considered options

- **rust10x for new code only.** Rejected. Agents copy the nearest example, so two styles side by side spread the old one.
- **One pull request restyling everything.** Rejected. Nobody can review it, and it conflicts with every change in flight.

## Consequences

The one deliberate departure from rust10x stays: an error's `Display` prints its readable message instead of `{self:?}`, because panels show error text to users.
