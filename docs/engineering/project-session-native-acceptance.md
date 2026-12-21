# Project Session creation from a real ChatGPT client

Issue #5546 requires an actual ChatGPT connector call and a correlated native
provider reply. Use this procedure for the operator handoff once the tested
Server, MCP and Agent revisions are available in staging.

## Prepare one isolated run

1. Read the protected staging deployment record. Record the exact source SHA,
   GitOps revision, workload identities and image digests, and the attestation
   Run ID and attempt. Check the deployed Agent version as well as the MCP
   endpoint. For SC-07 the tested revision must also be the selected merged
   main SHA. Capture a second matching deployment observation after execution.
2. Use a dedicated staging test Agent with the intended providers configured
   and a disposable Project with an explicitly declared existing location on
   that Agent. Use an empty fixture directory and a test account authorized
   for the fixture. Give each supported provider its own fresh Session. The
   operator handing off the run records the actual Agent ID, Project ID and
   canonical location. Keep provider credentials in the configured runtime.
3. In the real ChatGPT staging connector, refresh tool discovery. Record the
   connector host, UTC start time, tool catalog revision if present, and the
   native client invocation references available to the operator.
4. Generate a new UUID for each create, enter and submit action. Choose a
   fresh marker per provider, e.g. `N5546-<run UUID>-codex`. The Session name
   can be `n5546-<run UUID>-codex`. Preserve IDs and timestamps across
   reconciliation. Keep every observation confined to the fixture.

## Issue the calls in ChatGPT

Replace the uppercase values below with the staging fixture values. JSON
objects represent MCP tool arguments. Project Get must return the declared
location for the same Agent.

| Tool | Arguments |
|---|---|
| `nession_server_project_get` | `{"project_id":"PROJECT"}` |
| `nession_session_create` | `{"scope":{"kind":"project","project_id":"PROJECT"},"attempt_id":"CREATE_UUID","agent_id":"AGENT","name":"NAME","target":{"kind":"existing","working_dir":"LOCATION"}}` |
| `nession_server_project_session_list` | `{"project_id":"PROJECT","agent_id":"AGENT","force":true}` |
| `nession_coding_agent_list_providers` | `{"agent_id":"AGENT"}` |

Keep the create reply and the list readback from before dispatch. Require a
successful create naming the expected Project, Session and instance, and an
entry with the same Agent, Session name and instance in the returned Project.
A stale Agent, missing entry, mismatch or ambiguous create leaves the run
incomplete. Reconcile read-only before retrying the same creation intent.

### Codex and AGY

Use the provider ID from discovery. `NAME` below is the Session name;
`INSTANCE` comes from the verified readback. Preserve the entire conversation
reference object returned by the provider. Replace the complete sample
reference in each call with that observed object. Its scope fields are part
of its identity.

| Tool | Arguments |
|---|---|
| `nession_coding_agent_enter` | `{"agent_id":"AGENT","session":"NAME","expected_session_instance_id":"INSTANCE","provider_id":"PROVIDER","operation_request_id":"ENTER_UUID","mode":"new"}` |
| `nession_coding_agent_status` | `{"agent_id":"AGENT","session":"NAME","provider_id":"PROVIDER"}` |
| `nession_coding_agent_get_conversation` | `{"agent_id":"AGENT","conversation_ref":{"scope":{"agent_id":"AGENT","provider_id":"PROVIDER","storage_scope_id":"STORAGE_SCOPE"},"provider_conversation_id":"CONVERSATION"}}` |
| `nession_coding_agent_submit` | `{"agent_id":"AGENT","session":"NAME","expected_session_instance_id":"INSTANCE","provider_id":"PROVIDER","runtime_instance_id":"RUNTIME","expected_conversation_ref":{"scope":{"agent_id":"AGENT","provider_id":"PROVIDER","storage_scope_id":"STORAGE_SCOPE"},"provider_conversation_id":"CONVERSATION"},"operation_request_id":"SUBMIT_UUID","prompt":"Reply with exactly MARKER."}` |
| `nession_coding_agent_get_conversation` | `{"agent_id":"AGENT","conversation_ref":{"scope":{"agent_id":"AGENT","provider_id":"PROVIDER","storage_scope_id":"STORAGE_SCOPE"},"provider_conversation_id":"CONVERSATION"}}` |

A pending enter calls for bounded status readback. Require a current runtime
for the expected incarnation and a verified conversation binding before
submit. Retain the pre-submit message baseline. Page the post-submit history
until it contains the new user prompt and a subsequent assistant reply equal
to the marker. Record the distinct message identifiers. An unsupported
operation, uncertain delivery or missing reply remains visible in the record.

### Claude

Use the same create and Project list sequence for a fresh Claude fixture.
Pass the canonical Session ID returned by create, including its Agent prefix.

| Tool | Arguments |
|---|---|
| `nession_claude_status` | `{"agent_id":"AGENT","session_id":"SESSION_ID"}` |
| `nession_claude_enter` | `{"agent_id":"AGENT","session_id":"SESSION_ID","mode":"new"}` |
| `nession_claude_status` | `{"agent_id":"AGENT","session_id":"SESSION_ID"}` |
| `nession_claude_get_conversation` | `{"agent_id":"AGENT","conversation_id":"CONVERSATION"}` |
| `nession_claude_submit` | `{"agent_id":"AGENT","session_id":"SESSION_ID","conversation_id":"CONVERSATION","prompt":"Reply with exactly MARKER."}` |
| `nession_claude_get_conversation` | `{"agent_id":"AGENT","conversation_id":"CONVERSATION"}` |

Require verified idle status in the chosen conversation before submit. Record
its pre-submit baseline, then the new user message and exact assistant reply
as above. Preserve a pending or refused outcome. Historical Sessions and raw
terminal input are outside this procedure.

## Return the observations

Return one bounded record per provider with the deployment references,
fixture identities, create attempt, native client invocation references and
times, Project list readback, conversation and operation identifiers, user
and assistant message identifiers and the fixture marker. For Claude,
record the selected Claude conversation ID. Include any missing step and
reason. Preserve the original client-side observations for provenance and
the independent provider-side readback for the actual reply. Share only
fixture records and public deployment metadata.

The Case writer binds evidence to the selected Case tree, Issue contract and
exact source. On the registered `staging` target, `mcp-catalog` proves tool
discovery. The protected `terminal-session-readback` operation introduced by
#5560 runs on an Issue-owned `staging-01` allocation. It verifies Project
membership, terminal input and conversation readback for its declared Case.
Its terminal fixture does not exercise ChatGPT's native enter/submit calls.

Keep the allocation, Case and deployment evidence for each Issue separate.
SC-07 and SC-09 remain pending until the trusted writer can authenticate
the ChatGPT invocation, provider reply and deployment window required above.
