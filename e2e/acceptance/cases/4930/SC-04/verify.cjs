'use strict';
// #4930 SC-04: CLI, MCP, and Protocol contract verification across Server and
// Agent mount management surfaces.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const cliOut = crateTests('nession-cli', ['--lib', 'args::tests'], 600_000);
  assertRan(cliOut, ['args::tests::the_complete_leaf_command_and_flag_matrix_is_pinned']);
  const mcpOut = crateTests('nession-mcp', ['--lib'], 600_000);
  assertRan(mcpOut, [
    'tools::tests::registry_advertises_session_and_env_tools',
    'tools::tests::every_registered_tool_advertises_a_documented_output_contract',
    'tools::tests::representative_success_replies_conform_to_their_declared_output',
  ]);
  const codegenOut = crateTests('nession-protocol-codegen', ['--lib'], 600_000);
  assertRan(codegenOut, [
    'tests::every_advertised_contract_is_in_the_catalog',
    'tests::the_catalog_names_the_wires_the_runtimes_declare',
  ]);
  const summary = `SC-04 verified CLI command matrix, MCP baseline mount/image tools, and Protocol codegen catalog at ${sha.slice(0, 12)}`;
  evidence.push({ type: 'runtime', value: summary });
  return summary;
});
