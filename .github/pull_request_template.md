<!-- One change per pull request. CONTRIBUTING.md has the rules; docs/maintaining.md the steps for a bug. -->

## What and why

<!-- What was wrong or missing, and what this changes. "Fixes #<issue>" when there is one. -->

## How it was checked

<!-- The test that failed before the change and passes with it (file and name), and the levels of
     scripts/check.sh that passed on the last commit, with the line `check: all passed (...)`. -->

- [ ] A test fails without this change and passes with it
- [ ] `scripts/check.sh fast` passed; `scripts/check.sh ref` too when the change is seen with flight software or in the page
- [ ] No test was weakened or removed, no `unsafe`, no action left unpinned
- [ ] The documents that describe the behaviour say what the code now does (`docs/requirements.md`, `CHANGELOG.md` for the API, the record JSON or a plugin trait)
