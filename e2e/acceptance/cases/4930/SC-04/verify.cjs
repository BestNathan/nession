'use strict';
// #4930 SC-04: CLI, MCP, and Protocol contract verification across Server and
// Agent mount management surfaces.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const cliOut = crateTests('nession-cli', ['--lib', 'args::tests'], 600_000);
  assertRan(cliOut, 'the_complete_leaf_command_and_flag_matrix_is_pinned');
  const mcpOut = crateTests('nession-mcp', ['--lib'], 600_000);
  assertRan(mcpOut, 'tools::');
  const codegenOut = crateTests('nession-protocol-codegen', ['--lib'], 600_000);
  assertRan(codegenOut, 'every_advertised_contract_is_in_the_catalog');
  evidence.push({
    type: 'runtime',
    value: `SC-04 verified CLI command matrix, MCP baseline mount/image tools, and Protocol codegen catalog at ${sha.slice(0, 12)}`,
  });
});
