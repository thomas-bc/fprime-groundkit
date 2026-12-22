# Reviewing a pull request

What a reviewer checks before a pull request is merged. The reviewer does not author it and does not merge it.

## Before the first review

Read [AGENTS.md](../AGENTS.md), [CONTRIBUTING.md](../CONTRIBUTING.md), [architecture.md](architecture.md),
[requirements.md](requirements.md) and [tests/README.md](../tests/README.md), then build `fprime-gk` and `Ref`
as the last one says, so that a change can be tried by hand.

## For each pull request

1. **Read the whole diff and the code around it**, not the description. Judge the diff against its own base:
   a conflict with another open pull request is for its author to rebase, not a finding. Say so when two open
   pull requests change the same function, or when one makes a text of the other wrong without a conflict.
2. **Do not repeat what the workflow did.** When `fast`, `msrv` and `ref` are green on the commit reviewed,
   do not run them again. Run `scripts/check.sh compare` when bytes on the link or the output of a tool
   the Python GDS also has change: the workflow does not run it on a pull request.
3. **See the test fail.** For a fix, undo the fix alone (keep the new test), run that test, and see it fail
   for the reason of the report; then restore the tree (`git status` shows nothing). A test that passes
   without the fix proves nothing. When undoing does not compile, put the old behaviour back by hand.
4. **Try it by hand with `Ref`**: the case of the description, then the cases beside it that the test does
   not have (zero, negative, empty, with and without `--history`, a stored run, a second client at the
   same time, the option together with those it may conflict with). Most defects are found here.
5. **Compare the texts with the behaviour seen**: `--help`, the user guide, the skill for users, the
   requirement and its evidence in `docs/requirements.md`, `docs/migrating-from-fprime-gds.md` for a
   difference from the Python GDS, `CHANGELOG.md` for `/api/v1`, the record JSON, a plugin trait or a
   public type.

## What to judge

- Correctness at the edges, and what the user reads when something is refused: one line that names the
  option or the file and says what to do.
- Would the test catch the regression? Does it have the case that tells the new behaviour from the old?
- No test weakened, skipped or removed. A comparison replaced by another is accepted when the new one is
  at least as strict for the purpose; say why in the review.
- The rules of [CONTRIBUTING.md](../CONTRIBUTING.md#what-must-stay-true): no fixed sleep and no fixed port
  in a test, no `unsafe`, no plugin depending on a plugin except in its tests, actions pinned by commit.
  No new dependency without need. No secret value in a message.
- Maintenance: a second way to do what the tree already does, a bound that hides a cause, a public type
  changed without a word in the changelog. Say when a simpler design would do.
- Introduced or already there? A line the diff changes, or an old line the diff calls for the first time,
  belongs to the pull request. Anything else is reported to the maintainer, not on the pull request.

## The review

One review per pull request, as a comment (not an approval, not a request for changes), with inline comments
on the lines concerned:

1. First line: `Ready` or `Needs changes`.
2. **Blocking**: what must change before the merge, or `none`. Blocking is wrong behaviour, a text that says
   what the code does not do, a test that does not test, or a broken rule.
3. **Non-blocking**: the few points that matter, not a list of details.
4. **Ran**: the commit, the tests seen failing without the change, the levels run, what was done by hand.

After a new commit, review again and say what is resolved. A decision the owner already made is not reopened.
A test that fails once in a level and passes alone is reported to the maintainer with its name.
