#!/usr/bin/env bash
# Open, update or close the single `ops-alert` issue after a monitored workflow run completes.
#
# - Failure (failure / timed_out) and the previous completed run of the same workflow also failed:
#   open the alert issue, or add a comment to the open one, with the run link and an error summary.
# - Success, and the latest completed run of every monitored workflow succeeded: close the issue.
# - Anything else (first failure, cancelled, skipped): nothing.
#
# Environment: GH_TOKEN, REPO (owner/name), RUN_ID, RUN_URL, WORKFLOW_ID, WORKFLOW_NAME, CONCLUSION,
# HEAD_BRANCH, MONITORED (space-separated workflow file names, e.g. "scan.yml site-health.yml").
# Values reach this script as environment variables only; nothing from the run is evaluated.
set -euo pipefail

LABEL=ops-alert
TITLE="Ops alert: automated checks are failing"
api() { gh api -H "Accept: application/vnd.github+json" "$@"; }

case "$CONCLUSION" in
  success) state=ok ;;
  failure|timed_out|startup_failure) state=failed ;;
  *) echo "conclusion '$CONCLUSION': ignored"; exit 0 ;;
esac
[[ "$RUN_ID" =~ ^[0-9]+$ && "$WORKFLOW_ID" =~ ^[0-9]+$ ]] || { echo "bad run or workflow id"; exit 1; }

open_issue=$(gh issue list -R "$REPO" --label "$LABEL" --state open --json number --jq '.[0].number // empty' --limit 1 2>/dev/null || true)

# Previous decisive (success or failure) completed run of a workflow on the default branch, excluding $2.
latest_conclusion() { # $1 workflow id or file, $2 run id to skip ("" for none)
  api "repos/$REPO/actions/workflows/$1/runs?branch=$HEAD_BRANCH&status=completed&per_page=20" \
    --jq "[.workflow_runs[] | select((.id | tostring) != \"$2\")
           | select(.conclusion == \"success\" or .conclusion == \"failure\" or .conclusion == \"timed_out\" or .conclusion == \"startup_failure\")
           | select(.event == \"schedule\" or .event == \"workflow_dispatch\")][0].conclusion // \"none\""
}

if [ "$state" = failed ]; then
  prev=$(latest_conclusion "$WORKFLOW_ID" "$RUN_ID")
  if [ "$prev" = success ] || [ "$prev" = none ]; then
    echo "first failure of $WORKFLOW_NAME (previous: $prev): no alert yet"; exit 0
  fi
  # Error summary: failed jobs, their failed steps, and the error annotations (code-fenced, truncated).
  jobs=$(api "repos/$REPO/actions/runs/$RUN_ID/jobs?filter=latest&per_page=100")
  summary=$(jq -r '.jobs[] | select(.conclusion == "failure" or .conclusion == "timed_out")
                   | "- \(.name): \(.conclusion); failed step: \([.steps[]? | select(.conclusion == "failure") | .name] | join(", ") | if . == "" then "-" else . end)"' <<<"$jobs" | head -n 30)
  notes=""
  for jid in $(jq -r '.jobs[] | select(.conclusion == "failure" or .conclusion == "timed_out") | .id' <<<"$jobs" | head -n 10); do
    notes+=$(api "repos/$REPO/check-runs/$jid/annotations?per_page=50" \
      --jq '.[] | select(.annotation_level == "failure") | .message | gsub("```"; "'"'''"'") | .[0:300] | gsub("\n"; " ")' 2>/dev/null | head -n 10 || true)
    notes+=$'\n'
  done
  notes=$(grep -v '^$' <<<"$notes" | head -n 25 || true)
  body_file=$(mktemp)
  {
    echo "**$WORKFLOW_NAME** failed twice in a row (this run: $CONCLUSION, previous run: $prev)."
    echo
    echo "Run: $RUN_URL"
    echo
    echo "Failed jobs:"
    echo "${summary:-- (no job details available)}"
    echo
    echo "Errors:"
    echo '```'
    echo "${notes:-(no error annotations)}"
    echo '```'
    echo
    echo "What to do: docs/ops/runbook.md, section \"When the nightly fails\" / \"Alerts\". This issue closes itself when every monitored workflow succeeds again."
  } > "$body_file"
  gh label create "$LABEL" -R "$REPO" --color B60205 --description "Automated operations alert" --force > /dev/null
  if [ -n "$open_issue" ]; then
    gh issue comment "$open_issue" -R "$REPO" --body-file "$body_file" > /dev/null
    echo "updated alert issue #$open_issue"
  else
    gh issue create -R "$REPO" --title "$TITLE" --label "$LABEL" --body-file "$body_file"
  fi
  rm -f "$body_file"
  exit 0
fi

# Success: close only when every monitored workflow's latest decisive run succeeded.
[ -n "$open_issue" ] || { echo "no open alert issue"; exit 0; }
for wf in $MONITORED; do
  [[ "$wf" =~ ^[A-Za-z0-9._-]+\.ya?ml$ ]] || { echo "bad workflow name $wf"; exit 1; }
  c=$(latest_conclusion "$wf" "")
  if [ "$c" != success ] && [ "$c" != none ]; then
    echo "$wf is still failing ($c): alert stays open"; exit 0
  fi
done
gh issue close "$open_issue" -R "$REPO" --comment "Resolved: $WORKFLOW_NAME succeeded ($RUN_URL) and every monitored workflow's latest run is green." > /dev/null
echo "closed alert issue #$open_issue"
