---
paths:
  - ".github/**"
---

## Verification Gates — What Runs Where

Verification is completed locally. CI is not run on `feature/*` → `dev` PRs; it runs only on
`dev` → `main` deploy PRs.

```
feature/*  ──[local verification: pre-push hook]──▶  dev  ──[PR + CI]──▶  main
                    ↑                        ↑
              the real gate is here      CI only runs here
```

| When | What | Who |
|------|--------|------|
| During development | run `composer analyse` + `composer test` as needed | person / Claude |
| Before pushing to `dev` | `composer check` (cs-check + PHPStan + PHPUnit) is required — do not push if it fails | pre-push hook |
| `feature/*` → `dev` PR | No CI. Code review only | — |
| `dev` → `main` PR | Full GitHub Actions (cs-check + PHPStan + migrate + PHPUnit) | CI |

Having no CI on `feature → dev` means the `dev` branch can receive unverified code.
If several features pile up in that state and CI runs for the first time on the deploy PR, it
becomes expensive to find which commit broke things, and deployment gets blocked. **Local
verification is the only line of defense, so skipping it is a rule violation.** The same applies
when Claude does the work — actually run `composer check` and check the output before creating a
PR targeting `dev`. Don't move on assuming "it'll probably pass."

### Enforced via Git Hooks

Rather than relying on habit, this is enforced via committed hooks. Activate once right after
cloning (usually no manual setup is needed, since `composer install`'s `post-install-cmd` runs it
automatically):

```bash
git config core.hooksPath .githooks
```

| Hook | Behavior |
|----|------|
| `pre-commit` | Auto-formats staged `*.php` with PHP-CS-Fixer and re-stages it. Does not block the commit |
| `pre-push` | Runs `composer check` only when the push target is `dev`; aborts the push on failure |
| `pre-push` | Unconditionally blocks direct pushes to `main` — deployment only via a `dev` → `main` PR (merge commit) |

- Pushes to `feature/*` are not verified — to avoid slowing down fast iteration during development.
- Docs-only changes (pushes that only touch `*.md`, `docs/**`, `.claude/rules/**`) are automatically
  skipped by `pre-push` since there's no code to compare against, even when targeting `dev`. As soon
  as even a single line of code is mixed in, full verification kicks back in immediately.
- Emergency bypass: `SKIP_HOOKS=1 git push ...` (or `git commit ...`)
- With partial staging via `git add -p`, `pre-commit` may pull unstaged changes into the commit too —
  use `SKIP_HOOKS=1` in that case.
- In an environment without PHP/Composer, both hooks automatically skip verification and CI performs
  the final check (however, `pre-push`'s block on direct pushes to `main` always applies regardless
  of whether Composer is present).

## CI (GitHub Actions)

Automatic verification runs only on `dev` → `main` **deploy PRs** (not on `feature/*` → `dev` PRs).
Defined in: `.github/workflows/ci.yml`.

```yaml
on:
  pull_request:
    branches: [main]     # does not run on PRs targeting dev
```

Leaving `branches` empty would run this on every PR, defeating the policy above. Since `dev` → `main`
deploy PRs are merged with a merge commit (global rule), the exact commit combination that passed CI
lands on `main` as-is.

- **Concurrency**: in-progress runs are canceled when a new push lands on the same ref (`concurrency.cancel-in-progress`)

### Runs on a self-hosted runner

Instead of a GitHub-hosted runner, this runs on **a single organization (`aivance-kr`) self-hosted
runner** (triggered by a hosted-runner billing issue). Both CI (the `backend` job) and CD (the
`deploy` job) use the same runner — `runs-on: [self-hosted, Linux, X64]`.

- **MySQL/Redis**: Linux self-hosted runners natively support `services:` Docker containers.
  The `backend` job declares MySQL and Redis via a `services:` block — the Actions runner handles
  startup, health checks, and cleanup after the job ends, so no separate `docker run`/`docker rm`
  steps are needed.
- **Ports**: this runner uses host ports that don't overlap with other repositories' self-hosted CI
  service containers — MySQL `23306`, Redis `26379` (overridable via `CI_MYSQL_PORT`/`CI_REDIS_PORT`).
  When adding a new repository to this runner, always check that ports don't collide.
- **Reverting to a hosted runner**: change `runs-on` back to `ubuntu-latest` — the `services:` block
  works the same way on GitHub-hosted Linux runners.
- **Claude does not register runners on your behalf** — since this is a system-level configuration
  change (installing a system service, etc.), a person must run the commands shown on the GitHub
  organization's `Settings → Actions → Runners → New runner` page directly.

### `backend` job — PHP · PHP-CS-Fixer · PHPStan · PHPUnit

With MySQL and Redis started as `services:` containers, verification runs in this order:

1. setup-php `8.4` (extensions: `mbstring intl pdo_mysql redis curl dom xml tokenizer`, coverage via `pcov`)
2. Composer cache → `composer install`
3. Copy `.env.example` → `.env`, then inject the CI DB, Redis, and `JWT_SECRET`
4. Create subdirectories under `var/` (not tracked by git, to guarantee the runtime path)
5. `composer cs-check` (PHP-CS-Fixer dry-run)
6. `composer analyse` (PHPStan level 8)
7. Build the test schema via `php bin/console migrate`
8. `composer test` (PHPUnit unit and DB integration)

> New PHP code must pass PHPStan level 8 and have green related PHPUnit tests to pass CI. Write `tests/` tests alongside every new feature.

### `rust` job — rustfmt · Clippy · cargo test

Runs in parallel with `backend` for the Axum + SQLx port under `rust/` (no MySQL/Redis — unit tests only).

1. Install `cc` via apt only if missing (native crates such as `ring` need it)
2. `dtolnay/rust-toolchain@stable` with `rustfmt`, `clippy` + `Swatinem/rust-cache`
3. `cargo fmt --all -- --check`
4. `cargo clippy --all-targets --locked -- -D warnings`
5. `cargo test --locked`

> Run the same three commands in `rust/` before pushing Rust changes — `cargo fmt` fixes formatting.

## CD (Deployment)

A push to `main` (i.e., a `dev → main` PR merge) triggers **automatic SSH deployment** to the
production server. Defined in: `.github/workflows/deploy.yml`.

- **Trigger**: push to `main` + `workflow_dispatch` (manual / rollback)
- **Concurrency**: `deploy-production` group — only 1 concurrent deployment, `cancel-in-progress: false`
- **Job runner**: runs on the same organization self-hosted runner as CI (`runs-on: [self-hosted, Linux, X64]`)
- **Target**: a single Ubuntu + Apache + PHP-FPM (`php8.5-fpm`) server (deployed via SSH using appleboy/ssh-action — the deploy target server is separate from this job runner)

### Rust port build (on the runner, before SSH)

The production server has **no Rust toolchain (cargo)** and must not need one. The workflow has two jobs:

- `build-rust` — runs `cargo build --release --locked` when the commit has `rust/Cargo.lock`, and
  hands the binary to the next job as an artifact with its sha256. It gets **no production secrets and no
  `environment`**, because `build.rs`/proc-macros execute repository code during the build.
- `deploy` — checks the build result first (a failed build fails this job, so the Slack failure
  notification still fires, and the server is untouched), verifies the artifact's sha256, and uploads it
  with plain `scp` (not `appleboy/scp-action`, a Docker container action that cannot see the runner
  workspace) to `<DEPLOY_PATH>/rust/target/release/aitessera.new`.

Both jobs run only for `refs/heads/main`: the server always resets to `origin/main`, so a manual run
from another ref would ship a binary that does not match the deployed source.

### Deployment procedure (executed via SSH on the server)

1. `git reset --hard origin/main` — bring in the latest main
2. Create the `var/` directory — **must happen before composer/migrate** (to guarantee runtime log/cache paths)
3. `composer install --no-dev --optimize-autoloader`
4. `php bin/console migrate` — grep the output for exceptions and `exit 1` to abort the deploy if found
5. Clear caches (OPcache / Redis application cache)
6. `sudo -n systemctl reload apache2` + reload the running `php*-fpm` service — zero downtime, refreshes OPcache (an FPM reload failure only logs a warning)
7. Swap the Rust binary — install `.new` only when this run passed its sha256 and `sha256sum -c` passes
   (a leftover `.new` from an earlier run is deleted, never installed); then `ldd` it (abort if a library/`GLIBC_x.y` is `not found`,
   i.e. the runner's glibc is newer than the server's), then `mv -f` it into place; restart
   `aitessera-rust.service` only if that unit exists (needs a sudoers NOPASSWD entry for
   `systemctl restart aitessera-rust`)
8. **Slack notification** — after the SSH deploy steps (1-7) finish, the GitHub Actions runner sends
   the result to an Incoming Webhook (`SLACK_WEBHOOK_URL`) in separate success (`if: success()`) and
   failure (`if: failure()`) steps

> **Migration pitfall**: a DB connection failure or migration exception can still leave the CLI exit
> code at 0. `set -e` may not catch this, so capture the output, check it directly for exception
> patterns (`[...Exception]`, `Unable to connect`, `Access denied`), and abort the deploy on failure.

> **var/ chmod pitfall**: `var/cache`/`var/logs` files created at runtime by Apache (`www-data`) are
> not owned by the deploy account, so `chmod -R 775 var` fails with `Operation not permitted`.
> Treat this `chmod` as best-effort (`2>/dev/null || echo …`); the root fix is the setgid setup in
> server prep below.

### Required GitHub Secrets (`production` environment)

`DEPLOY_HOST` · `DEPLOY_USER` · `DEPLOY_SSH_KEY` · `DEPLOY_PORT` · `DEPLOY_PATH`

- `SLACK_WEBHOOK_URL` (optional) — when set, notifies deploy success/failure via a Slack Incoming
  Webhook. If unset, the notification step is automatically skipped and the deployment itself is
  unaffected.
- `DEPLOY_SSH_HOST_KEY` (optional) — the server's SSH host public key, one line `<type> <base64>`
  (verify it on the server, e.g. `cat /etc/ssh/ssh_host_ed25519_key.pub` without the comment). When set,
  the Rust upload step pins it (`StrictHostKeyChecking=yes`); when unset it falls back to `accept-new`
  with a warning.

### One-time server preparation

- **GitHub read-only deploy key** — set the server repo remote to SSH (`git@github.com:...`) (HTTPS fails with `could not read Username`)
- **Production `.env`** with real DB, Redis, and JWT credentials (missing this causes `Access denied` during migrate)
- **Passwordless sudo**: in `/etc/sudoers.d/aitessera-deploy`, `<DEPLOY_USER> ALL=(ALL) NOPASSWD: /usr/bin/systemctl reload apache2, /usr/bin/systemctl reload php8.5-fpm` (missing the apache2 rule this fails with `sudo: a password is required`)
- Apache's `DocumentRoot` is `public/`; `var/` must be writable by the Apache user (`www-data`)
- **var/ setgid setup (recommended)** — eliminates chmod failures caused by ownership conflicts at the root:
  ```bash
  sudo chown -R <DEPLOY_USER>:www-data <DEPLOY_PATH>/var
  sudo chmod -R 2775 <DEPLOY_PATH>/var   # setgid: new files inherit the www-data group
  ```

### After deployment — first operator account (one-time)

Deployment includes only migrations; **seeders are not run automatically.** If the server has no operator (`role=1`) account, create one with `operator:create`. The password is read from a hidden prompt (twice), never from an argument, so it stays out of shell history and the process list. Re-running with an existing email in the same affiliation is a no-op.

```bash
cd <DEPLOY_PATH> && php bin/console operator:create --email=<EMAIL> --name=<NAME> --affiliation=aivance --contact=<CONTACT>
```

> Do **not** run `seed:run` in production: `TestUserSeeder` is for development only and creates `admin@aivance.test` with a password that is committed to the repository.
