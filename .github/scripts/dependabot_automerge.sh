#!/usr/bin/env bash
# Merge open Dependabot pull requests that are patch or minor updates and whose checks all passed.
#
# A pull request is merged only when ALL of these hold:
#  - opened by Dependabot, every commit authored by dependabot[bot] (nobody else pushed to it);
#  - every dependency in the commit metadata is `version-update:semver-patch` or `-minor`;
#  - every check run on the head commit is completed with success, skipped or neutral, and the
#    required checks below are present and successful (the golden corpus too when the pull request
#    touches engine/ or tools/php/);
#  - GitHub reports it mergeable. It is merged with --match-head-commit, so a new push stops it.
#
# Environment: GH_TOKEN, REPO (owner/name). DRY_RUN=1 only prints decisions.
set -euo pipefail

REQUIRED=("Engine (Rust build + test)" "Licences (cargo-deny)" "PHP tools (PHPCompatibility via PHP_CodeSniffer)")
GOLDEN="Golden corpus (accuracy gate)"

prs=$(gh pr list -R "$REPO" --author "app/dependabot" --state open --limit 50 \
       --json number,headRefOid,isDraft,mergeable,files)
for n in $(jq -r '.[] | select(.isDraft | not) | .number' <<<"$prs"); do
  sha=$(jq -r --argjson n "$n" '.[] | select(.number == $n) | .headRefOid' <<<"$prs")
  [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || continue
  skip() { echo "#$n: skip ($1)"; }

  commits=$(gh api "repos/$REPO/pulls/$n/commits?per_page=100")
  if [ "$(jq '[.[] | select(.author.login != "dependabot[bot]")] | length' <<<"$commits")" != 0 ]; then
    skip "has commits not authored by Dependabot"; continue
  fi
  types=$(jq -r '.[].commit.message' <<<"$commits" | sed -n 's/^ *update-type: *//p' | sort -u)
  if [ -z "$types" ]; then skip "no update metadata"; continue; fi
  if grep -qvxE 'version-update:semver-(patch|minor)' <<<"$types"; then
    skip "not patch/minor: $(tr '\n' ' ' <<<"$types")"; continue
  fi

  runs=$(gh api "repos/$REPO/commits/$sha/check-runs?per_page=100" --jq '[.check_runs[] | {name, status, conclusion}]')
  if [ "$(jq '[.[] | select(.status != "completed")] | length' <<<"$runs")" != 0 ]; then skip "checks still running"; continue; fi
  bad=$(jq -r '.[] | select(.conclusion | IN("success", "skipped", "neutral") | not) | .name' <<<"$runs")
  if [ -n "$bad" ]; then skip "failed checks: $(tr '\n' ',' <<<"$bad")"; continue; fi
  need=("${REQUIRED[@]}")
  if jq -e --argjson n "$n" '.[] | select(.number == $n) | any(.files[]; .path | test("^(engine|tools/php)/"))' <<<"$prs" > /dev/null; then
    need+=("$GOLDEN")
  fi
  missing=""
  for c in "${need[@]}"; do
    jq -e --arg c "$c" 'any(.[]; .name == $c and .conclusion == "success")' <<<"$runs" > /dev/null || missing+="$c; "
  done
  if [ -n "$missing" ]; then skip "required checks missing: $missing"; continue; fi
  if [ "$(jq -r --argjson n "$n" '.[] | select(.number == $n) | .mergeable' <<<"$prs")" != MERGEABLE ]; then
    skip "not mergeable"; continue
  fi

  if [ "${DRY_RUN:-0}" = 1 ]; then echo "#$n: would merge $sha"; continue; fi
  if gh pr merge "$n" -R "$REPO" --squash --delete-branch --match-head-commit "$sha"; then
    echo "#$n: merged"
  else
    echo "::warning::#$n: merge failed (see the log); left open for a person"
  fi
done
