# Maintaining

For the person who owns the repository: how a bug gets fixed with a coding agent (GitHub Copilot in the
cloud is the one described; another agent reads the same files), what to look at in its pull request, and
what needs a person. What the agent itself follows is [AGENTS.md](../AGENTS.md).

## What the agent is given

| File | For |
|---|---|
| [AGENTS.md](../AGENTS.md) | The instructions every agent reads first: layout, checks and their times, the steps of a bug fix |
| `.agents/skills/gk-dev-*/SKILL.md` | Skills for work on this repository: reproduce a bug, degrade the link, look at the page. Loaded when the task matches their description |
| `.agents/skills/fprime-groundkit/SKILL.md` | The skill for users, printed by `fprime-gk skill`: operating a GDS |
| `scripts/check.sh setup` | Builds what the checks need |
| `.github/workflows/copilot-setup-steps.yml` | Runs `setup` before a Copilot session on GitHub Actions starts, with the Cargo cache `check.yml` fills on the default branch. The one file that is for Copilot alone |
| `.github/ISSUE_TEMPLATE/bug.yml` | Asks a reporter for what a reproduction needs |

## Handing over a bug

1. Have an issue that can be reproduced from its text alone: the bug form asks for the version, the command
   lines, the deployment and framing, expected and actual, and the files of the run. Complete it yourself
   when the reporter did not: the agent reads the title, the description and the comments present when it is
   assigned, and nothing added to the issue later.
2. One bug per issue. Say what done means when it is not plain ("`--timeout 0` returns at once with exit 1").
   Name the file or the test when you know it; it saves the search.
3. Assign the issue to Copilot (Assignees, on the issue). It works on a branch `copilot/...` and opens a
   pull request.
4. Further direction goes in a comment on the pull request that mentions `@copilot`, by someone with write
   access; gather the remarks in one review rather than several comments, each starts work.

A session on GitHub Actions ends after 59 minutes, whatever is left. `setup` takes about 3 minutes of it
with the cache, before the agent starts; `fast` and `ref` then take about 10 each time it runs both. A task that needs more than one such session is too large: split it.

## Looking at its pull request

[reviewing.md](reviewing.md) is what a reviewer checks on any pull request. These are the points that
matter more when an agent wrote it:

- **Run the workflow.** The checks do not start by themselves on a pull request of Copilot: press
  "Approve and run workflows". Read the diff first; the workflow runs its code.
- **The test.** It fails without the fix (the description says which test; check it out with the change of
  `src` reverted when in doubt) and it is at the lowest level that shows the bug.
- **Nothing weakened.** No test removed, skipped, loosened or given a longer timeout; no `#[allow]`, no
  `unsafe`, no fixed sleep or port; no change of `fixtures/`; no change under `.github/workflows` that was
  not asked for; no new dependency without need (`Cargo.toml`, `Cargo.lock` and `THIRD_PARTY_RUST.txt` change together).
- **Documents.** When what a user sees changed, the texts step 4 of
  [Fixing a bug](../AGENTS.md#fixing-a-bug) lists changed with it.
- **Firewall warnings.** A request the firewall refused is reported in the description of the pull request,
  with the address: the work may have gone on without a tool or a build.
- **One change.** The pull request does what the issue asks and no more.

## Settings of the repository

They are set by hand, once; nothing in the tree can set them.

| Where | Setting |
|---|---|
| Account or organization, Copilot | Copilot in the cloud enabled for this repository, on a plan that includes it |
| Settings, Copilot, Internet access | Firewall on, recommended allowlist on. Custom allowlist: `github.com` (`scripts/fprime.sh` clones `nasa/fprime` and its submodules from it). crates.io, PyPI and the browser of Playwright are in the recommended list |
| Settings, Copilot | Leave "Require approval for workflow runs" on |
| Settings, Actions, General | Actions allowed; workflow permissions "Read repository contents" |
| Settings, Rules | The ruleset of the default branch takes changes by pull request; add "Require status checks to pass" with `fast`, `msrv` and `ref` (`compare` and `deep` do not run on a pull request: never require them). Do not require an approving review while one person maintains the repository: who asked Copilot for a pull request cannot approve it. A ruleset that restricts who creates branches needs a bypass for Copilot, or it cannot push `copilot/...` |
| Default branch | `copilot-setup-steps.yml`, `AGENTS.md` and the skills are read from the default branch. A merge that changes the setup workflow or `scripts/` runs it on the default branch: see it pass in the Actions tab |
| Labels | `bug`, which the bug form sets |

The setup takes the Cargo cache that `check.yml` saves on the default branch, and builds `Ref` itself, as
`check.yml` does. When the cache is gone (GitHub removes caches that are not used), the session builds the
workspace as well: minutes, within the limit.

## What needs a person

- Approving the workflow run, reviewing and merging.
- The nightly run of `check.yml`: `compare` (against the Python GDS) and `deep` run only there and gate no
  pull request. `Ref` is built from the `devel` branch of `nasa/fprime`, so a night that fails with no
  change here is most often a change there: read it before handing over the next issue.
- Anything outside this repository: `nasa/fprime`, a release, a tag, a setting, a secret.
- Hardware: a serial port, a radio, flight software other than `Ref` on this machine. Attach the run
  directory to the issue instead; the agent replays `gk-run.db` and reads `raw.log`.
- A judgement of design: a rule of [CONTRIBUTING.md](../CONTRIBUTING.md#what-must-stay-true) that a fix
  would relax, a change of the record JSON or of a trait, a new dependency. Decide first, then hand over.
- A change of `scripts/fprime.rev`, of `fixtures/`, of the vendored JavaScript: these follow upstream and
  are compared by hand ([CONTRIBUTING.md](../CONTRIBUTING.md#checks)).
- The look of the page: the agent can take screenshots and read them, a person decides whether it is right.

## Releases

A release is a tag `v<version>`. `.github/workflows/release.yml` then builds the four wheels, runs each on its
platform and attaches them with `SHA256SUMS` to a new GitHub release. Nothing goes to PyPI or crates.io.

1. In a pull request: the version in `Cargo.toml` (`[workspace.package]`, its one place), `Cargo.lock` with it
   (`cargo update --workspace`), `CHANGELOG.md`, and each line of the documents that writes the version. No check
   reads those: `grep -rn '<old version>' README.md docs` lists them (the install addresses of
   the user guide, which hold it twice each; the `tag` lines of `docs/plugins.md`; the sentences that say what the
   version does). The release notes the workflow writes are one line, a link to Installing: add a link to
   `CHANGELOG.md` at the tag by hand (its links are relative and break when its text is pasted in a release).
   The tests take the version from the build: `grep -rn '<old version>' crates
   plugins examples python tests` shows what a later change added (the two lines of
   `tests/cli/test_pytest_plugins.py` are made-up metadata and stay). What nothing watches is compared with
   upstream now ([CONTRIBUTING.md](../CONTRIBUTING.md#checks)). A change of `Cargo.toml` builds and runs the four wheels. For the first release the version is
   there already: run the workflow by hand on `main` (Actions, release, Run workflow).
2. Merge it, with the three levels of `scripts/check.sh` passed on that commit, `compare` included (Actions, check,
   Run workflow).
3. Tag that commit: `git tag v<version> <commit>`, then `git push origin v<version>`. A tag that is not the version of
   `Cargo.toml` is refused before anything is built.
4. See the run pass, then install from the release once with the line of the
   [user guide](user-guide.md#installing). At the first release, remove its "404 until the release is published". When a job fails for a reason outside the code, run it again; nothing is
   released before the last one.

Users pin the hashes of the wheels: never replace a file of a release or move a tag, make a new version instead.

### Publishing to PyPI later

Until this is done the name `fprime-groundkit` is unclaimed on PyPI: anyone can take it. The wheels are the ones PyPI
accepts, and no token is stored: PyPI trusts the workflow itself.

1. On PyPI, Your account, Publishing, add a pending publisher: project `fprime-groundkit`, owner `thomas-bc`,
   repository `fprime-groundkit`, workflow `release.yml`, environment `pypi`. The first upload takes the name, not
   this form.
2. In the settings of the repository, Environments, create `pypi`. A required reviewer there makes each upload wait
   for a person.
3. Add this job to `release.yml`, with the action pinned by the commit of its latest release:

   ```yaml
   pypi:
     needs: release
     runs-on: ubuntu-latest
     environment: pypi
     permissions:
       id-token: write
     steps:
       - uses: actions/download-artifact@<commit>
         with: { pattern: wheel-*, path: dist, merge-multiple: true }
       - uses: pypa/gh-action-pypi-publish@<commit>
   ```

4. Replace the addresses of [Installing](user-guide.md#installing) by `pip install fprime-groundkit`, and the sentence of the README that says the package is not on PyPI.
