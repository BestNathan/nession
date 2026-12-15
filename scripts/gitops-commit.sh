#!/usr/bin/env bash
# gitops-commit.sh <env> <ref> [--repair-current]
# gitops-commit.sh <env> <authenticated-manifest-directory> --snapshot
#
# All environments deploy GHCR images {server,agent,ui}-<ref> (#4032).
# Staging and production also advance their independently owned MCP overlay
# in the same GitOps commit; other environments remain three-role deployments.
# Pushes a deploy commit ("deploy(<env>): <ref>") to the gitops branch.
# The ONLY writer of deployment desired state; used by staging.yml (staging
# branch auto-deploy), release.yml (production promotion) and deploy.yml
# (manual SHA deploys). ArgoCD consumes the gitops branch (issue #592).
#
# Push safety: workflow concurrency (gitops-writer) serializes writers across
# workflows; this rebase-retry loop is the second line against races.
set -euo pipefail

clone_gitops() {
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  git clone --quiet --branch gitops --depth 1 \
    "https://x-access-token:${TOKEN}@github.com/${GITHUB_REPOSITORY}.git" "$tmp"
}

commit_gitops() {
  git -c user.name="github-actions[bot]" \
      -c user.email="github-actions[bot]@users.noreply.github.com" commit -m "$1"
}

set_role_image() {
  local role="$1" tag="$1-$ref" expected=""
  if [[ -n "$snapshot_manifest" ]]; then
    tag="$(jq -er --arg role "$role" '.images[$role].tag' "$snapshot_manifest")"
    expected="$(jq -er --arg role "$role" --arg repo "$TARGET_IMAGE" \
      '.images[$role].digests[$repo] | select(test("^sha256:[0-9a-f]{64}$"))' "$snapshot_manifest")"
  fi
  kustomize edit set image "ghcr.io/${OWNER}/nession-$role=$TARGET_IMAGE:$tag${expected:+@$expected}"
}


write_issue_environment() {
  local operation=$1 output=$2 directory=${3:-} script_dir policy_script transaction env overlay_path artifact_id head
  local OWNER TOKEN TARGET_IMAGE ref snapshot_manifest
  if [[ "${GITHUB_REPOSITORY:-}" != BestNathan/nession ||
        "${GITHUB_WORKFLOW_REF:-}" != BestNathan/nession/.github/workflows/deploy-issue-environment.yml@refs/heads/main ||
        "${NESSION_ISSUE_ENVIRONMENT_POOL:-}" != enabled ||
        "${SNAPSHOT_ISOLATED_LANE:-}" != staging-01 ]]; then
    echo "Issue environment write requires the enabled trusted-main owner workflow" >&2
    return 1
  fi
  TOKEN="${GITHUB_TOKEN:?gitops-commit.sh needs GITHUB_TOKEN}"
  OWNER=bestnathan
  TARGET_IMAGE=ghcr.io/bestnathan/nession
  script_dir="$(cd "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
  policy_script="$script_dir/deployment-identity-policy.mjs"
  clone_gitops
  transaction="$tmp/.git/issue-environment.json"
  node "$script_dir/issue-environment-writer.mjs" "$tmp" "$operation" "$transaction" "$directory"
  cd "$tmp"
  git add -- environments/issue-pool.json
  local credential_path reference_path
  credential_path="$(jq -er '.credential.path // ""' "$transaction")"
  if [[ -n "$credential_path" ]]; then
    env="$(jq -er '.slot.environment_id' "$transaction")"
    overlay_path="$(node "$policy_script" issue-environment-overlay-path "$env")"
    reference_path="$(jq -er '.credential.reference_path' "$transaction")"
    (
      cd "${overlay_path%/*}"
      node "$policy_script" check-snapshot-route "$overlay_path" kustomization.yaml
      kustomize edit add resource "${credential_path##*/}"
      kustomize edit add patch --path "${reference_path##*/}"
      kustomize edit set replicas nession-server=0 nession-agent=0 nession-ui=0
      kustomize build . | node "$script_dir/issue-environment-credential.mjs" "$transaction"
    )
    git add -- "$credential_path" "$reference_path" "$overlay_path"
  fi
  local targets revocation_path
  targets="$(jq -er '.quiesce | join("\n")' "$transaction")"
  if [[ -n "$targets" ]]; then
    while IFS= read -r env; do
      overlay_path="$(node "$policy_script" issue-environment-overlay-path "$env")"
      revocation_path="$(jq -er --arg env "$env" 'first(.revocations[] | select(.environment_id == $env) | .path) // ""' "$transaction")"
      (
        cd "${overlay_path%/*}"
        node "$policy_script" check-snapshot-route "$overlay_path" kustomization.yaml
        kustomize edit set replicas nession-server=0 nession-agent=0 nession-ui=0
        if [[ -n "$revocation_path" ]]; then
          kustomize build . | node "$script_dir/issue-environment-credential.mjs" "$transaction" "$env"
        fi
      )
      if [[ -n "$revocation_path" ]]; then git add -- "$revocation_path"; fi
      git add -- "$overlay_path"
    done <<<"$targets"
  fi
  if [[ "$operation" == release-step || "$operation" == release-proof ]]; then
    local new_resource archived_resources receipt resource
    new_resource="$(jq -er '.added_release_resource // ""' "$transaction")"
    archived_resources="$(jq -er '(.removed_release_resources // []) | join("\n")' "$transaction")"
    receipt="$(jq -er '.retained_release_receipt // ""' "$transaction")"
    if [[ -n "$new_resource" || -n "$receipt" ]]; then
      env="$(jq -er '.slot.environment_id' "$transaction")"
      overlay_path="$(node "$policy_script" issue-environment-overlay-path "$env")"
      (
        cd "${overlay_path%/*}"
        node "$policy_script" check-snapshot-route "$overlay_path" kustomization.yaml
        if [[ -n "$new_resource" ]]; then
          kustomize edit add resource "${new_resource##*/}"
          kustomize build . | /usr/bin/python3 -c 'import json,sys,yaml; json.dump(list(yaml.safe_load_all(sys.stdin)), sys.stdout)' |
            node "$script_dir/issue-environment-writer.mjs" "$tmp" verify-release-render "$transaction"
        fi
        if [[ -n "$receipt" ]]; then
          while IFS= read -r resource; do
            kustomize edit remove resource "${resource##*/}"
          done <<<"$archived_resources"
          kustomize build . >/dev/null
        fi
      )
      if [[ -n "$new_resource" ]]; then git add -- "$new_resource"; fi
      if [[ -n "$receipt" ]]; then
        git add -- "$receipt"
        while IFS= read -r resource; do git add -- "$resource"; done <<<"$archived_resources"
      fi
      git add -- "$overlay_path"
    fi
  fi
  if [[ "$operation" == apply && "$(jq -er '.result' "$transaction")" == APPLY ]]; then
    env="$(jq -er '.slot.environment_id' "$transaction")"
    artifact_id="$(jq -er '.slot.desired.manifest_artifact_id' "$transaction")"
    ref="$(jq -er '.slot.desired.source_sha' "$transaction")"
    updated_roles="$(jq -r '.slot.desired.updated_roles // empty | join(",")' "$transaction")"
    snapshot_manifest="$directory/nession-build-provenance.json"
    overlay_path="$(node "$policy_script" issue-environment-overlay-path "$env")"
    local runtime_patch_path=""
    set_desired_role_image() {
      local role="$1" tag digest
      tag="$(jq -er --arg role "$role" '.slot.desired.components[$role].image_tag | select(test("^[a-z]+-snapshot-[a-f0-9]{40}-[a-f0-9]{64}$"))' "$transaction")"
      digest="$(jq -er --arg role "$role" '.slot.desired.components[$role].image_digest | select(test("^sha256:[0-9a-f]{64}$"))' "$transaction")"
      kustomize edit set image "ghcr.io/${OWNER}/nession-$role=$TARGET_IMAGE:$tag@$digest"
    }
    (
      cd "${overlay_path%/*}"
      node "$policy_script" check-snapshot-route "$overlay_path" kustomization.yaml
      node "$script_dir/issue-environment-writer.mjs" "$tmp" normalize-runtime "$tmp/.git/issue-environment-runtime.json" "$env"
      if [[ -n "$updated_roles" ]] && jq -e '.changed == true' "$tmp/.git/issue-environment-runtime.json" >/dev/null; then
        echo "cooperative handoff overlay normalization requires a full role apply" >&2
        exit 1
      fi
      kustomize build . > "$tmp/.git/issue-environment-render-before.yaml"
      node "$script_dir/issue-environment-credential.mjs" "$transaction" \
        < "$tmp/.git/issue-environment-render-before.yaml"
      local role
      # A previous role-selective update may have left per-role overrides.
      # Always rebuild the full selection from the transaction so no stale
      # annotation can claim a role the new desired state no longer retains.
      for role in server agent ui; do
        kustomize edit remove annotation -i "nession.dev/snapshot-artifact-id-$role"
      done
      kustomize edit remove annotation -i "nession.dev/updated-roles"
      kustomize edit add annotation --force "nession.dev/snapshot-artifact-id:$artifact_id"
      if [[ -n "$updated_roles" ]]; then
        kustomize edit add annotation --force "nession.dev/updated-roles:$updated_roles"
        local replicas=()
        for role in server agent ui; do
          if [[ ",$updated_roles," == *",$role,"* ]]; then
            set_desired_role_image "$role"
            replicas+=("nession-$role=1")
          else
            local override
            override="$(jq -er --arg role "$role" '.slot.desired.components[$role].artifact_id | numbers | select(. > 0)' "$transaction")"
            kustomize edit add annotation --force "nession.dev/snapshot-artifact-id-$role:$override"
          fi
        done
        # Retained roles are never scaled or restarted by a selective apply.
        kustomize edit set replicas "${replicas[@]}"
      else
        for role in server agent ui; do
          set_role_image "$role"
        done
        kustomize edit set replicas nession-server=1 nession-agent=1 nession-ui=1
      fi
      node "$policy_script" check-snapshot-overlay "$overlay_path" kustomization.yaml
      if [[ -n "$updated_roles" ]]; then
        # Prove the render moved only the selected roles' PodTemplates. The
        # overlay must scope identity annotations out of PodTemplates or this
        # fails closed before any commit.
        kustomize build . > "$tmp/.git/issue-environment-render-after.yaml"
        /usr/bin/python3 -c 'import json,sys,yaml; json.dump({"before": list(yaml.safe_load_all(open(sys.argv[1]))), "after": list(yaml.safe_load_all(open(sys.argv[2])))}, sys.stdout)' \
          "$tmp/.git/issue-environment-render-before.yaml" \
          "$tmp/.git/issue-environment-render-after.yaml" |
          node "$script_dir/issue-environment-writer.mjs" "$tmp" verify-render-invariance "$transaction"
      fi
    )
    runtime_patch_path="$(jq -r '.runtime_patch_path // empty' "$tmp/.git/issue-environment-runtime.json")"
    if [[ -n "$runtime_patch_path" ]]; then git add -- "$runtime_patch_path"; fi
    git add -- "$overlay_path"
  fi

  if ! git diff --cached --quiet; then
    if [[ "$operation" == request || "$operation" == apply ]]; then
      node "$script_dir/issue-environment-writer.mjs" "$tmp" verify "$transaction"
    fi
    commit_gitops "deploy(issue-environment): $operation"
    if [[ "$operation" == release-proof ]]; then
      node "$script_dir/issue-environment-writer.mjs" "$tmp" verify-release-freshness "$transaction"
    fi
    git push origin gitops
  fi
  head="$(git rev-parse HEAD)"
  [[ "$(git ls-remote origin refs/heads/gitops | cut -f1)" == "$head" ]] ||
    { echo "GitOps state advanced before Issue environment readback" >&2; return 1; }
  jq --arg revision "$head" '. + {gitops_revision:$revision}' "$transaction" > "$output"
  if [[ "$operation" == release-proof && -n "$receipt" && -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    printf '\nRelease receipt `%s` is durable at GitOps `%s`. After Argo observes manifest removal, run the authorized Job reclamation readback.\n' \
      "$receipt" "$head" >> "$GITHUB_STEP_SUMMARY"
  fi
}

if [[ "${1:-}" == --issue-environment ]]; then
  write_issue_environment "${2:?operation required}" "${3:?output required}" "${4:-}"
  exit
fi

env=$1
ref=$2
repair=${3:-}
case "$env" in
  staging|staging-01|preprod|staging-ocicdn|production) ;;
  *) echo "unregistered GitOps environment" >&2; exit 1 ;;
esac
if [[ "$repair" == "--snapshot" ]]; then
  if [[ "$env" == staging-01 && "${NESSION_ISSUE_ENVIRONMENT_POOL:-}" == enabled ]]; then
    echo "staging-01 snapshots require current Issue ownership while the pool is enabled" >&2
    exit 1
  fi
  [[ "$env" == staging || "$env" == staging-01 ]] ||
    { echo "snapshots require a registered non-production deployment lane" >&2; exit 1; }
elif [[ -n "$repair" && ( "$repair" != "--repair-current" || "$env" != "production" ) ]]; then
  echo "invalid GitOps repair mode" >&2
  exit 1
fi
# Production only ever ships released versions — the gitops-guard CI enforces
# this post-push; refuse pre-push so a bad commit never lands at all.
if [ "$env" = "production" ]; then
  echo "$ref" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$' \
    || { echo "refusing to write non-semver tag to production: $ref" >&2; exit 1; }
fi

OWNER="${GITHUB_REPOSITORY_OWNER,,}"
TOKEN="${GITHUB_TOKEN:?gitops-commit.sh needs GITHUB_TOKEN}"
SOURCE_IMAGE="ghcr.io/${OWNER}/nession"
TARGET_IMAGE="${SOURCE_IMAGE}"

snapshot_manifest=""
overlay_path="environments/$env/nession/kustomization.yaml"
if [[ "$repair" == "--snapshot" ]]; then
  policy_script="$(cd "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)/deployment-identity-policy.mjs"
  overlay_path="$(node "$policy_script" snapshot-overlay-path "$env" "${SNAPSHOT_ISOLATED_LANE:-}")"
  snapshot_manifest="$ref/nession-build-provenance.json"
  snapshot_artifact="$(jq -er '.artifact_id | numbers | select(. > 0)' "$ref/build-source.json")"
  ref="$(jq -er '.source_sha | select(test("^[0-9a-f]{40}$"))' "$snapshot_manifest")"
  [[ "${SNAPSHOT_EXPECTED_GITOPS_SHA:-}" =~ ^[a-f0-9]{40}$ ]] ||
    { echo "snapshot deployment requires the reviewed GitOps revision" >&2; exit 1; }
fi

# Staging and production must not advance until every role has both platforms
# remotely readable from GHCR. This includes repair of an existing release.
if [[ -z "$snapshot_manifest" && ( "$env" == staging || "$env" == production ) ]]; then
  for img in server agent ui mcp; do
    tag="${img}-${ref}"
    # GHCR can return HTTP 401 to raw curl manifest requests while the Docker
    # Registry challenge/token flow still permits anonymous image pulls.
    # Buildx performs that negotiation, just as Kubernetes containerd does.
    if ! manifest="$(docker buildx imagetools inspect --raw "${TARGET_IMAGE}:${tag}")"; then
      echo "GHCR image ${tag} unavailable; refusing to advance $env GitOps" >&2
      exit 1
    fi
    if ! jq -e '
      [.manifests[]? | select(.platform.os == "linux") | .platform.architecture]
      | index("amd64") != null and index("arm64") != null
    ' <<< "${manifest}" >/dev/null; then
      echo "GHCR image ${tag} missing amd64 or arm64; refusing $env GitOps update" >&2
      exit 1
    fi
  done
fi

msg="deploy($env): $ref"
clone_gitops
cd "$tmp/${overlay_path%/*}"
if [[ -n "$snapshot_manifest" ]]; then
  [[ "$(git rev-parse HEAD)" == "$SNAPSHOT_EXPECTED_GITOPS_SHA" ]] ||
    { echo "GitOps advanced since the reviewed snapshot deployment revision" >&2; exit 1; }
  if [[ "$env" == staging-01 ]]; then
    node "$policy_script" check-snapshot-route "$overlay_path" kustomization.yaml
  elif [[ "${SNAPSHOT_SOURCE_ON_MAIN:-}" != true ]]; then
    echo "Pending: feature source requires an approved isolated staging-01 lane" >&2
    exit 1
  fi
  kustomize edit add annotation --force "nession.dev/snapshot-artifact-id:$snapshot_artifact"
elif grep -q '^  nession.dev/snapshot-artifact-id:' kustomization.yaml; then
  kustomize edit remove annotation nession.dev/snapshot-artifact-id
fi

# Recovery is not a new release or a rollback. Re-check the actual cloned
# desired state under the shared writer lock before making any changes.
if [[ "$repair" == "--repair-current" ]]; then
  for role in server agent ui; do
    grep -Fxq "  newTag: ${role}-${ref}" kustomization.yaml || {
      echo "production core is not uniformly at $ref; refusing repair" >&2
      exit 1
    }
  done
fi


for img in server agent ui; do
  set_role_image "$img"
done
if [[ -n "$snapshot_manifest" && "$env" == staging-01 ]]; then
  node "$policy_script" check-snapshot-overlay "$overlay_path" kustomization.yaml
fi

# Staging and production host a separate Argo CD Application for MCP.
# Both applications advance in ONE GitOps commit to the same release identity.
# Refuse a partial promotion if the required MCP overlay is absent.
if [[ "${env}" == "staging" || "${env}" == "production" ]]; then
  mcp_overlay="${tmp}/environments/${env}/mcp"
  if [[ ! -f "${mcp_overlay}/kustomization.yaml" ]]; then
    echo "missing $env MCP GitOps overlay: ${mcp_overlay}/kustomization.yaml" >&2
    exit 1
  fi
  cd "${mcp_overlay}"
  set_role_image mcp
fi
cd "${tmp}"

if git diff --quiet; then
  echo "no image change for $env @ $ref — nothing to commit"
  if [[ -n "$snapshot_manifest" ]]; then
    printf 'GITOPS_SNAPSHOT_V1 environment=%s source_sha=%s gitops_revision=%s artifact_id=%s\n' \
      "$env" "$ref" "$(git rev-parse HEAD)" "$snapshot_artifact"
  fi
  exit 0
fi

git add -A
commit_gitops "$msg"

# A guarded snapshot update is a compare-and-swap against the reviewed
# GitOps revision. Retrying requires reading a fresh revision and lane state.
if [[ -n "$snapshot_manifest" ]]; then
  git push origin gitops
  printf 'GITOPS_SNAPSHOT_V1 environment=%s source_sha=%s gitops_revision=%s artifact_id=%s\n' \
    "$env" "$ref" "$(git rev-parse HEAD)" "$snapshot_artifact"
  exit 0
fi

# A repair must never be rebased onto a different desired-state version.
# A concurrent GitOps writer makes this fast-forward push fail; rerun to
# re-read and validate the current core version rather than forcing a write.
if [[ "$repair" == "--repair-current" ]]; then
  git push origin gitops
  echo "pushed: $msg (repair)"
  exit 0
fi

for i in $(seq 1 10); do
  # Auto-deploy remains bound to the current protected staging SHA even
  # if staging advances after the release verification but before pushing.
  if [[ "${env}" == "staging" && -n "${DEPLOY_SOURCE_SHA:-}" ]]; then
    [[ "${DEPLOY_SOURCE_SHA}" =~ ^[a-f0-9]{40}$ && "${DEPLOY_SOURCE_SHA:0:7}" == "${ref}" ]] ||
      { echo "invalid source-bound Staging deployment identity" >&2; exit 1; }
    current_staging="$(git ls-remote origin refs/heads/staging | cut -f1)"
    [[ "${current_staging}" == "${DEPLOY_SOURCE_SHA}" ]] ||
      { echo "staging advanced; refusing stale source-bound GHCR deployment" >&2; exit 1; }
  fi
  if git pull --rebase origin gitops && git push origin gitops; then
    echo "pushed: $msg"
    exit 0
  fi
  sleep "$((i * 3))"
done
echo "gitops push failed after retries: $msg"
exit 1
