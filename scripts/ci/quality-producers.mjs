// Inline producers that run alongside the Gate matrix. Each entry owns only
// the inputs of its named artifact or independent workflow assertion.
import {selectImpact} from '../../gates/lib/impact.mjs';

const cargoConfig = ['**/Cargo.toml','Cargo.lock','rust-toolchain','rust-toolchain.toml',
  '.cargo/**','scripts/rustc-wrapper.sh'];
const nativeCrates = ['agent','cli','server','common','runtime','tmux','sandbox','protocol',
  'erofs','claude-code','agy','coding-agent','codex','git','github','mcp','client'];
const workflowInputs = ['.github/workflows/**','.github/actions/**'];
const controllerInputs = ['scripts/lib/agent/orchestration/**','scripts/lib/agent/store/**'];
const definitions = [
  ['actionlint','workflow-check',workflowInputs],
  ['controller','workflow-check',[...workflowInputs,...controllerInputs]],
  ['ws_baseline','rust-check',[...cargoConfig,'crates/nession-runtime/**']],
  ['native','native-macos-check',[...cargoConfig,...nativeCrates.map(c => 'crates/nession-'+c+'/**'),
    'skills/**','plugins/product/nession/metadata.json','scripts/native-macos-runtime-check.sh','scripts/lib/native-macos-runtime-driver.mjs',
    '.github/workflows/release-production.yml']],
  ['web_build','web-tests',['web/**','design/**','docs/design/**','crates/nession-protocol/**',
    'crates/nession-protocol-codegen/**','scripts/ci/web-build-artifact.mjs','.npmrc','package.json','pnpm-lock.yaml','pnpm-workspace.yaml','.pnpmfile.cjs','justfile']],
  ['analytics','tooling-check',['scripts/repository-analytics/**','.github/workflows/metrics-repository-analytics.yml']],
];
const checks = definitions.map(([id,,inputs]) => ({
  id, mode:'strict', inputs, requires:[], implicitInputs:['.github/workflows/ci-quality.yml',
    'scripts/ci/quality-plan.mjs','scripts/ci/quality-plan-outputs.mjs','scripts/ci/quality-producers.mjs'],
}));

export function producerScope(paths,emptyIntegration = false) {
  const decisions = selectImpact(checks,paths,{emptyIntegration});
  return {decisions, flags:Object.fromEntries(decisions.map(d=>[d.id,d.decision==='required']))};
}

export function qualityFlags(decisions, producers) {
  const selected = decisions.filter(d=>d.decision==='required');
  return {
    rust:producers.ws_baseline || selected.some(d=>d.requires.includes('cargo')),
    web:producers.web_build || selected.some(d=>d.requires.includes('web-deps')),
    tooling:selected.length > 0 || producers.analytics,
    workflow:producers.controller || producers.actionlint,
    instruction:selected.some(d=>d.id==='instruction-contract'),
    native:producers.native,analytics:producers.analytics,
    ws_baseline:producers.ws_baseline,actionlint:producers.actionlint,controller:producers.controller,
  };
}
