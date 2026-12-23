# CI/CD workflow setup

There is one GitHub Actions workflow: `.github/workflows/ci-cd.yml`.

## What it does

- Pull requests to `main`: validates the whole monorepo; does not deploy.
- Pushes to `main`: validates, then triggers Render API/web deploy hooks when the corresponding secrets exist.
- Manual **Actions → DefComm Calendar CI/CD → Run workflow**: validates, then lets an operator select `render` or `vps` as the deployment target.

Validation requires committed `pnpm-lock.yaml` and `services/calendar-api/Cargo.lock` files. Generate them once with `./dc lock`, inspect and commit them. CI uses `pnpm install --frozen-lockfile` and Cargo `--locked` so builds do not silently resolve new dependency versions.

## Render repository secrets

After creating the Render Blueprint and enabling a deploy hook for each service, add:

- `RENDER_API_DEPLOY_HOOK_URL`
- `RENDER_WEB_DEPLOY_HOOK_URL`

A successful push to `main` triggers each configured hook. Keep the hook URLs secret; anyone holding a hook URL can request a deployment. For a terminal-triggered deploy, export both hook URL variables in the current shell and run `./dc deploy:render`; the command never prints the URLs or writes them to `.env`.

## VPS repository secrets

Configure the following secrets only when you are ready to deploy to the VPS. The workflow permits VPS deployment only from `main`; configure a GitHub `production` environment with required reviewers if you want a manual approval gate:

| Secret | Value |
|---|---|
| `VPS_HOST` | VPS public hostname or address |
| `VPS_USER` | Dedicated deploy account |
| `VPS_SSH_PRIVATE_KEY` | Private SSH key accepted for that account |
| `VPS_KNOWN_HOSTS` | Verified known-hosts entry for the VPS |
| `VPS_APP_DIR` | Absolute repository path, e.g. `/opt/defcomm-calendar` |

The VPS deploy account must be able to fetch the repository's `main` branch and run Docker Compose. Configure a read-only Git deploy key on the VPS for repository fetches. Docker access is effectively root-level access, so protect the account and SSH key accordingly. Verify the SSH host fingerprint before adding it to `VPS_KNOWN_HOSTS`; do not blindly trust an unverified `ssh-keyscan` result.

## Release procedure

1. Merge the change to `main` only after review.
2. Wait for the validation job to pass.
3. Confirm both Render deploys are healthy and complete the [Render smoke test](render.md#smoke-test).
4. Open **Actions → DefComm Calendar CI/CD → Run workflow**, choose `vps`, and run it against `main`.
5. Verify web/API health, logs, database migration status and a test event on the VPS.

The workflow does not deploy to the VPS automatically on every push. VPS deployment is an explicit manual promotion after QA.
