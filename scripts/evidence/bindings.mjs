// Data-only historical source bindings (#4892).
//
// The Evidence Provider Registry is source/type oriented. A historical
// Requirement may still have an independently authenticated receipt that was
// produced for its original exact source. That binding is DATA: an Issue
// number selects a query scope, a stage/phrase anchor, and a typed codec in
// this file. Providers contain no Issue-number branches and no collector
// routing; they execute the bindings for the source family they own.
//
// Adding an Issue-specific branch to a provider, registry, workflow, or
// executor is therefore an architecture violation, not an extension point.

const POST = Object.freeze(['post-merge']);
const PR = Object.freeze(['pr']);
const STAGING_OR_POST = Object.freeze(['staging', 'post-merge']);

// Exact event sources reviewed for historical atomic Quality attempts. GitHub
// stops returning their live pull_requests associations after a head advance or
// merge. The reader still authenticates the merge lineage and the original
// producer, policy, plan and attempt before accepting these locators.
//
// These rows are the reviewed fallback for a missing or ambiguous commit -> PR
// association. quality-attempt.mjs first derives the same locator from the
// sealed quality-impact plan artifact and GitHub's immutable
// commits/<head>/pulls association; a reviewed row always takes precedence.
export const HISTORICAL_QUALITY_PR_SOURCES = Object.freeze([
  // #5239 accepted PR-stage source on PR #5285. The merged Actions mapping was
  // cleared after the head advanced; the original attempt plan
  // is artifact 16479507692 (quality-impact-48697186201-1) with scope
  // markers Bind protected Quality policy [7437eefd…] and Preserve
  // exact-source Quality plan [4658473a…].
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5285, runId:48697186201, attempt:1,
    head:'409b149a518ad3e04834ee513610f4709dd62b5d', base:'1bed34a80b34ebda3342f253671fae0ff869a6c6',
    policySha:'7437eefd906f56e3c259a67a0744098cdc71addf',
    digest:'4658473a4cbf969622b1225b92c3f9c63b4778b9142d517bfa69598c1202cd6e',
  }),
  // #5239 verified successor merged head on PR #5285. Original attempt plan:
  // artifact 16491783054 (quality-impact-48725216471-1) scope markers Bind
  // protected Quality policy [bb1d0b81…] and Preserve exact-source Quality
  // plan [8272b200…].
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5285, runId:48725216471, attempt:1,
    head:'f922ed4eee3eafcf1d089654d39bc32c9755d5ba', base:'5ad1de13a179b6efaf33c1d1d53cc08c8125b68a',
    policySha:'bb1d0b818164155d2eb4344def1ff5437ac856fa',
    digest:'8272b2009fa894b756c54b089651aa391559824cfbe3f3c2ecdb8761e040bc60',
  }),
  // #5238 accepted PR-stage source on PR #5264 (merged to staging). Original
  // attempt plan: artifact 16451635239 (quality-impact-48636356655-1) scope
  // markers Bind protected Quality policy [377bb164…] and Preserve
  // exact-source Quality plan [09e37871…].
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:5264, runId:48636356655, attempt:1,
    head:'b278d09986e72e69453ada48ce918de9cf2f9151', base:'27755fc456f9f6a2c1c2e0ceabdd0cfda6125bba',
    policySha:'377bb164139b473a4816269c67a864f100cf9eed',
    digest:'09e37871292177aa099274ad7b4e4641c668527d8cd179a0c96c1880f8dc9d10',
  }),
  // #5238 verified successor merged head on PR #5264 (merged to staging).
  // Original attempt plan: artifact 16473697399
  // (quality-impact-48683609414-1) scope markers Bind protected Quality
  // policy [4bcb04eb…] and Preserve exact-source Quality plan [4aafc08a…].
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:5264, runId:48683609414, attempt:1,
    head:'0f6cd986fa385f2fe7039c92d1a8dcfe10efcac0', base:'1eaa2b680e558386c377cba1a489db0e3c6302e9',
    policySha:'4bcb04eb8dfcf48ce9972ec8c9b6c854770a7b31',
    digest:'4aafc08a182a8b7d92137838ab4ed53e1a7f016d75ca2e745f5a76bec693c4ae',
  }),
  // #5279: accepted #5252 SC-01 source on PR #5253. Original attempt plan:
  // GitHub Actions artifact 16431475566 (quality-impact-48599250983-1);
  // scope markers Bind protected Quality policy [30a4034d…] and Preserve
  // exact-source Quality plan [232250c7…].
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5253, runId:48599250983, attempt:1,
    head:'40825e87457d23a16e126ab6cdbb6a09de493ee2', base:'e236aa8f912d181423c0fa79333fc1bc9853a871',
    policySha:'30a4034dc92770e72409a69d8b8990e9f77e1296',
    digest:'232250c76636d7b4c38c65cd58919b23aedce59c19614d97ea426961e215598d',
  }),
  // #5279: same #5252/#5253 verified successor head. Original attempt plan:
  // GitHub Actions artifact 16437140472 (quality-impact-48611367372-1);
  // scope markers Bind protected Quality policy [377bb164…] and Preserve
  // exact-source Quality plan [1cea68af…].
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5253, runId:48611367372, attempt:1,
    head:'e423f9c88f392583695a595685197583ef3f4b7b', base:'ccd4e3d64939756bc97c38902df5fc4c63d07724',
    policySha:'377bb164139b473a4816269c67a864f100cf9eed',
    digest:'1cea68af908c51ee72de0ba55baffa334316f6393f507412813e8c428e1d1245',
  }),
  // #5273: accepted #5169 SC-01 source on PR #5180. Original attempt plan:
  // GitHub Actions artifact 16261385786 (quality-impact-48255258385-1);
  // scope markers Bind protected Quality policy [2c0373ca…] and Preserve
  // exact-source Quality plan [61b8aa44…].
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:5180, runId:48255258385, attempt:1,
    head:'cd2e6707a46861aa0923afc4f21c27b28f5e1df3', base:'cf600f1f3aaed1bf594715e72aa65747b4351566',
    policySha:'2c0373ca4eab473fc5efe086930693f5a9641558',
    digest:'61b8aa4485cde797f03708b7fb4c5c3cb6b0ed660d45d5d197ad12e36f07d8ab',
  }),
  // Original attempt plan: GitHub Actions artifact 16327910217.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5215, runId:48388356455, attempt:1,
    head:'d2f48a72a5323b0e8740063568ce4f867bc33f0a', base:'4c6f98a78f3350eda551acc19fbf5d5f31eb5f32',
    policySha:'990e310df036677ea00e9d8486d9edf4c08e3844',
    digest:'434e2c97491c15ab0fead670bb257af516715f3df0022eff572bf4dbe2d511b8',
  }),
  // Original attempt plan: GitHub Actions artifact 16363440692.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5215, runId:48464395968, attempt:1,
    head:'cbd450c28e14b5af61ddb1b85ca617ce69639856', base:'d2a346474c35aff852f5217d30ed0f9c436e2178',
    policySha:'10dbceddf4f81beeb925c517cfdff87969c13d57',
    digest:'b456ab7b9dc3e78dfa3cd80983682d4c10dc5585d8f3abfd0075125fab517c02',
  }),
  // Original Quality artifact 16095441886 and its independently protected preflight.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5098, runId:47897745886, attempt:1,
    head:'60f274b228c3e1fd65c402c9874c8e9439354e84', base:'ee4b4bb416aaef3569ca58620975ed62af07f37e',
    policySha:'595b11a1d01cb05e6591fb343f69f490b1bdb536', preflightRun:'47897744591',
    digest:'e2f1338760bba7be6570a30495dafbab785d4afb4e1009b3ffa29174f487c67e',
  }),
  // Original version PR attempt plan: GitHub Actions artifact 16037613590.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5078, runId:47770730622, attempt:1,
    head:'9c10beadb9addce68f9d649aa4cb5143a627e437', base:'d48543ccdb4812371f47d48f885f464626b65fc3',
    policySha:'595b11a1d01cb05e6591fb343f69f490b1bdb536',
    digest:'62713e91e30a21881ed1a84286d207441924f8c9660ff3af1ece868fcca4c8bc',
  }),
  // Original attempt plan: GitHub Actions artifact 15850290609.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:4997, runId:47348758762, attempt:1,
    head:'29d51615cbc33bda0828744b8534e535fa286154', base:'310f7db9c05bf4c92278e42c07271f9ce5c0286e',
    policySha:'310f7db9c05bf4c92278e42c07271f9ce5c0286e',
    digest:'f0bbf2e21b47b846c2f78cc6b7cce80c32b565241521b26ce0e7d69628aa4aa0',
  }),
  // Original attempt plan: GitHub Actions artifact 15862044263.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:4997, runId:47376932159, attempt:1,
    head:'a42528847c9a1727a3e4a2354193828dd42a2194', base:'6542c7ba7aa154d8eabf5ccc04c397e6e2c595c8',
    policySha:'6542c7ba7aa154d8eabf5ccc04c397e6e2c595c8',
    digest:'192ecbe1841cd2e6a12fc661165c6c024815f6d167b336bf2a8baeb09af330bd',
  }),
  // Original attempt plan: GitHub Actions artifact 15905859508.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:4997, runId:47460530539, attempt:1,
    head:'de9fc0181b317994eaf1d7bd11960584a6827056', base:'435928e1df2c205a91dc3f255f4606201e1c9397',
    policySha:'435928e1df2c205a91dc3f255f4606201e1c9397',
    digest:'32bcbd83d1f69572f08f53d944cd61bf742d8eb3786704f1873bcccb110c7e1f',
  }),
  // Original attempt plan: GitHub Actions artifact 16030991314.
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:5067, runId:47752433742, attempt:1,
    head:'de937b2e8b0fa00c5e8e9f47273a51f582e56710', base:'d9cd65735f92af791b14a3eb3f0129437c4ac57a',
    policySha:'595b11a1d01cb05e6591fb343f69f490b1bdb536',
    digest:'f4552d41cc732dc5bb8dd7bfcedaf8cf0af965ef4382f796d9cb2bcd4275c9af',
  }),
  // Original attempt plan: GitHub Actions artifact 16028513038.
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:5049, runId:47747844046, attempt:1,
    head:'14d4e2a49b4dddab0a030218a3ac60d160f8b49f', base:'51add49546d3fc22ab3550992ad69aa4018f2711',
    policySha:'595b11a1d01cb05e6591fb343f69f490b1bdb536',
    digest:'4d6aac5a27aeb649a8e026df6696e5fc7613202382f3e03408139d88a1a993be',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:5033, runId:47528587527, attempt:1,
    head:'92e05e1a73d24dc9c60e5b5daea523917c802b50', base:'ae292970641334ac02ab349d8532ff5dcffda93c',
    policySha:'595b11a1d01cb05e6591fb343f69f490b1bdb536',
    digest:'635eb3226e5429a80a0bd35dbf152625a3a6f4054576d32e78e4ede745899a9d',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:4959, runId:47279419887, attempt:1,
    head:'ee3488d8769b3923c5e2612fc4fb4476447f8201', base:'4646e7059031d1df69edb3c18ee2189954b9a68b',
    policySha:'4646e7059031d1df69edb3c18ee2189954b9a68b',
    digest:'6fa6d721d99f35a1e1b654d78ec9bd51d45330b742e1046e809dc092ac98b185',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4994, runId:47396699166, attempt:1,
    head:'5b6b959d48210719fc155d293f5e39765713d0ac', base:'871fbac0c269c6b5882bb5ed7716c576c10b8bab',
    policySha:'e0287fd983894065897d664422ecb179f42de7da',
    digest:'86beb01a171df1ed8ea1390f0420cb50d06bb06677461d87df36415cd569879f',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4994, runId:47361779512, attempt:1,
    head:'ce35dfb43d16773e5d713a03db9f1de48dad843b', base:'460547e084072713704c3f29fe2a856f4fbb490b',
    policySha:'6542c7ba7aa154d8eabf5ccc04c397e6e2c595c8',
    digest:'3c440791f35160a403e67b5f5ab7bf0df5dbb47d6d0bdc9fd3690cf3772cdcac',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4992, runId:47344670803, attempt:1,
    head:'a5f880b392c01880480f0100dd345ceba219c747', base:'0a041c30090b68679bebc37c86ca3b1641f33903',
    policySha:'038b06626c5e1a54f6bb63241a0be82592e80339',
    digest:'6efba98aa148f0bc1fa2809e2dd145c6fe2d1e1db7e127a2370e89b271b31e1e',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4992, runId:47350546841, attempt:1,
    head:'07c382bb1aaf930eb6e0a7d2d08b9f291ee2d222', base:'d8a81b0023409b582d28acac2d40c72e2306df88',
    policySha:'310f7db9c05bf4c92278e42c07271f9ce5c0286e',
    digest:'3168fc1825be3348a5e7b05fee5e1b9c93e02b4f0a839ade8e17bc70082c9d0f',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4981, runId:47330092484, attempt:1,
    head:'d723b43abbdd9dbd1aabab05757e80d5a7d1e6d6', base:'78c9454a4de5eeff1698b4f87cbce71292658639',
    mergeParent:'f7427d5daa5cf058f393f005fe3d5c0b9e0d6222',
    policySha:'799fe91e16d938e766e31353eb0133ac3cc6e149',
    digest:'8f3a974604dbf171f3cceda0da81a22253c3ac01835aa4e1d9e4c662d832f543',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4966, runId:47314478462, attempt:1,
    head:'596caf8415ac0d3595c2c7abac9ed9fbdbc87399', base:'887d47f09052742b44b16de6fa8f748988ca7718',
    policySha:'cbe5ba988325a6f2d1a4e3ba6166f0b422f313b8',
    digest:'f6c4b1e5bf15c07302eafbd8ae010416e5a4934b93ae4f4737ecea1623a46f1e',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4980, runId:47319949273, attempt:1,
    head:'82cd194522ee4141ff1c1a3bf0393aa34b22592c', base:'b64201ae2c35d727e0b1746717595ab217bbe80d',
    policySha:'d0faa51499c7119fd20351e1e0f5bdfde25d40ba',
    digest:'4b7bff0dd15f26d2cb567dd1ddf1d778919a588f2e0edabcf7fed9e8405452aa',
  }),
  Object.freeze({
    repo:'BestNathan/nession', target:'staging', prNumber:4980, runId:47327743750, attempt:1,
    head:'767ede0cfb59d6381d22a0ac6796d817690054e4', base:'85efab5fb93de2ccd47777924eb49d11a9771f0a',
    policySha:'799fe91e16d938e766e31353eb0133ac3cc6e149',
    digest:'f71203813c30f7d9012e3f941dfd8b81c15d0debb17be0b928ac661e89a45c51',
  }),
  // #5197 accepted PR-stage source. GitHub clears a merged PR's Actions
  // mapping; run 48294824135 is the accepted intermediate head on merged
  // PR #5199's protected two-parent merge lineage.
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5199, runId:48294824135, attempt:1,
    head:'473e2e3c7e59f6af6653984c15d2935229b89967', base:'e39a30f5d6a5452110d7321d4beb03249e5b445f',
    policySha:'2c0373ca4eab473fc5efe086930693f5a9641558',
    digest:'8c63ccc4ebb47e3b025633c6c5b965a2ebfa7b9566b9ee2cea52a33e6e9f4b29',
  }),
  // #5028 accepted PR-stage source. GitHub clears a merged PR's Actions
  // mapping; run 48056557855 is the accepted intermediate head on merged
  // PR #5127's protected two-parent merge lineage (artifact 16165639141).
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5127, runId:48056557855, attempt:1,
    head:'bd221307f40c33b6744410bb8fd98e2a2a98d64b', base:'9ee6bed1b0fe64e99203e37fe7e5d7d033e57a92',
    policySha:'4b0792178ce3eaed705c7602bd2fb2107711db7a',
    digest:'aec9edf3abbbb1333946f0d9754b5107d123888a2e57b129b80ede85c02930d8',
  }),
  // #5291 accepted PR-stage source on merged PR #5298. GitHub cleared the
  // merged run live Actions pull_requests mapping after the PR head advanced
  // from the accepted source to the reviewed Main-sync merge; the original
  // attempt plan is artifact 16492328981 (quality-impact-48727114479-1) with
  // scope markers Bind protected Quality policy [bb1d0b81…] and Preserve
  // exact-source Quality plan [eb924d75…].
  Object.freeze({
    repo:'BestNathan/nession', target:'main', prNumber:5298, runId:48727114479, attempt:1,
    head:'9547d8337db90ee1aa1689ac438fc6f1e88c0698', base:'0a9bdd2be519b6187788b90675d3c40a46eb14a4',
    policySha:'bb1d0b818164155d2eb4344def1ff5437ac856fa',
    digest:'eb924d753da281e0f02b8ab77cff070bbccf9f0b926b34749eb856ffba4bf8c6',
  }),

]);

function binding(spec) {
  return Object.freeze({
    ...spec,
    stages: Object.freeze(spec.stages),
  });
}

function issueBinding(spec) {
  return binding({
    ...spec,
    issues: Object.freeze(spec.issues),
  });
}

export const SOURCE_BINDINGS = Object.freeze([
  issueBinding({
    id: 'protected-quality-preflight-5101', family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/quality-preflight-replay.mjs', stages: POST, issues: [5101],
    codec: 'protected-quality-preflight', field: 'verified_protected_quality_preflight',
    anchor_sha: '275b09d0462a5778d088c46f1f18ace5b6d385f1',
    observation: {
      prNumber: 5098, head: '60f274b228c3e1fd65c402c9874c8e9439354e84',
      control: 'ee4b4bb416aaef3569ca58620975ed62af07f37e', run: 47897744591, attempt: 1,
      digest: 'a4f9f9bd514571aa9cc6f30dd068245ab2d7fa56c268f8b93125d118cddf0a63',
    },
  }),
  issueBinding({
    id: 'cloudflare-staging-plan-4868', family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/workflow-job.mjs', stages: POST, issues: [4868],
    codec: 'workflow-job', field: 'verified_cloudflare_staging_plan_job',
    anchor_sha: 'fd82cc9e57fd5a31175d89afa3e9b49ef651a277',
    observation: {
      repository: 'BestNathan/nession', runId: 46888784925, attempt: 1, jobId: 143487093984,
      event: 'push', workflowPath: '.github/workflows/deploy-configure-site.yml',
      headSha: 'fd82cc9e57fd5a31175d89afa3e9b49ef651a277', jobName: 'public-plan',
      requiredSteps: [
        'Install verified cf toolchain from immutable public OCI digest',
        'Read-only Cloudflare plan for approved public MCP sites only',
        'Read-only Cloudflare SSL and ruleset readback (protected public site)',
      ],
    },
  }),
  issueBinding({
    id: 'cloudflare-production-plan-4868', family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/workflow-job.mjs', stages: POST, issues: [4868],
    codec: 'workflow-job', field: 'verified_cloudflare_production_plan_job',
    anchor_sha: 'fd82cc9e57fd5a31175d89afa3e9b49ef651a277',
    observation: {
      repository: 'BestNathan/nession', runId: 46890643845, attempt: 1, jobId: 143493721638,
      event: 'workflow_dispatch', workflowPath: '.github/workflows/deploy-configure-site.yml',
      headSha: 'fd82cc9e57fd5a31175d89afa3e9b49ef651a277', jobName: 'public-plan',
      requiredSteps: [
        'Install verified cf toolchain from immutable public OCI digest',
        'Read-only Cloudflare plan for approved public MCP sites only',
        'Read-only Cloudflare SSL and ruleset readback (protected public site)',
      ],
    },
  }),
  issueBinding({
    id: 'cloudflare-bootstrap-inventory-4868', family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/workflow-job.mjs', stages: POST, issues: [4868],
    codec: 'workflow-job', field: 'verified_cloudflare_bootstrap_inventory_job',
    anchor_sha: 'fd82cc9e57fd5a31175d89afa3e9b49ef651a277',
    observation: {
      repository: 'BestNathan/nitops', runId: 46890698666, attempt: 1, jobId: 143493704186,
      event: 'workflow_dispatch', workflowPath: '.github/workflows/seal-cert-manager-cloudflare.yml',
      headSha: '512dadedad9745b5e439ab54bd6f79e0eac0806d',
      jobName: 'Offline seal and sanitized DNS inventory',
      requiredSteps: [
        'Install verified public immutable cf toolchain (no secrets)',
        'Verify native cf inventory commands offline',
        'Write sanitized DNS inventory and validate artifacts',
      ],
    },
  }),

  issueBinding({
    id: 'quality-attempt-4927', family: 'artifact.provenance', provider: 'artifact.provenance',
    owner: 'scripts/evidence/quality-history.mjs', stages: POST, issues: [4921],
    codec: 'quality-attempt', field: 'verified_tooling_quality_attempt',
    observation: {
      prNumber: 4927, runId: '47141943901', attempt: '1',
      head: '202f4e260043261ef614449238c2102940460864', base: 'fc641b5e3d9fdccd06fda913371e5af58f9f57a8',
      policySha: 'fc641b5e3d9fdccd06fda913371e5af58f9f57a8',
      reportDigest: 'c36cb2d262fa7d03e55580f2f42f4a85805acb02ca45ff055d51d7f6a4403041',
    },
  }),
  issueBinding({
    id: 'quality-attempt-4932', family: 'artifact.provenance', provider: 'artifact.provenance',
    owner: 'scripts/evidence/quality-history.mjs', stages: POST, issues: [4921],
    codec: 'quality-attempt', field: 'verified_mixed_quality_attempt',
    observation: {
      prNumber: 4932, runId: '47141693707', attempt: '1',
      head: 'ae0791274a01e3c9132f72f5b2e81531bbba4a62', base: 'df9a98830a46a70514b5ae7e78e8a5156430a993',
      policySha: 'df9a98830a46a70514b5ae7e78e8a5156430a993',
      reportDigest: 'cd9ff042450f544e8e03c8175c8a4209c992d33292aef4ed549f3f26cd4b6dd2',
    },
  }),
  issueBinding({
    id: 'quality-activation-4936', family: 'artifact.provenance', provider: 'artifact.provenance',
    owner: 'scripts/ci/quality-plan-review.mjs', stages: POST, issues: [4921],
    codec: 'quality-activation', field: 'verified_quality_activation_health',
    observation: {
      reviewRunId: '47260715364', prNumber: '4936', runId: '47260869706', attempt: '1',
      activation: 'b369100c368ba460cca9959706e4f192968222a5',
      request: {
        operation: 'activate', control: '344c61dedee4b0b5a4892e0a0e2ff70408432203',
        active: '344c61dedee4b0b5a4892e0a0e2ff70408432203',
        policy: '82bf25181d54ebdbb356e05139689d1ee2d1389e',
        source: '82bf25181d54ebdbb356e05139689d1ee2d1389e',
        manifest: '64a8ac2656a63c4f2f9c16f30a69af79824735bdd0639ab2c22d0ecae29f16ed',
        preflightRun: '47257762102', preflightAttempt: '1',
      },
    },
  }),
  issueBinding({
    id: 'automatic-quality-activation-5137', family: 'artifact.provenance', provider: 'artifact.provenance',
    owner: 'scripts/evidence/quality-registry-history.mjs', stages: POST, issues: [5137],
    codec: 'quality-registry-history', field: 'verified_quality_activation_health',
    observation: {
      merge: 'b56d5bc5dacfdc0e35d32f3503d41c5350e3912a', prNumber: 5098,
      control: 'bcc301e466b98a5b7c91321451e4c9f8bbff21ee', qualityRun: '48033913762',
      stage: '43f34b18e895525a696317adc7be13c02b0e5d53',
      policy: {revision: '4b0792178ce3eaed705c7602bd2fb2107711db7a',
        manifest: 'ff14fc3a9d04f0560e7ed9ea134cfd18950a574ec4e9c350f196fa8b0cb70d8e'},
      enrollment: {runId: 48017067261, head: 'bac4462dabe3ea18e62ecf7c6b2346096a2f4c79',
        event: 'workflow_dispatch', operation: 'enroll-automatic',
        commit: 'f6065ab4cf544f8bc18f3da16f01fd04d72c7e1a', previous: 'b275c8267cc726aa9e11b86db1abf16eb9d72071'},
      activation: {runId: 48036909665, head: 'b56d5bc5dacfdc0e35d32f3503d41c5350e3912a',
        event: 'workflow_run', operation: 'activate-automatic',
        commit: 'b1362c33d9d0b9a4484a5537119fc237eac1ba16', previous: '43f34b18e895525a696317adc7be13c02b0e5d53'},
    },
  }),
  // ---------------------------------------------------------------- PR stage
  issueBinding({
    id: 'pr-quality-cost-2917',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/acceptance-pr-quality-cost-study.mjs',
    stages: PR,
    issues: [2917],
    codec: 'pr-quality-cost',
    codec_stage: 'pre-merge',
    field: 'verified_pr_quality_cost_study',
    deletion_condition: 'Retire only after #2917 historical proof replay is no longer needed.',
  }),
  issueBinding({
    id: 'pr-secret-routing-4533',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/acceptance-pr-quality-cost-study.mjs',
    stages: PR,
    issues: [4533],
    codec: 'pr-secret-routing',
    codec_stage: 'pr',
    anchor_sha: 'e395e7326021503780592e8812be8ab8e66be3f1',
    field: 'verified_secret_routing_quality',
    deletion_condition: 'Retire only after #4533 historical proof replay is no longer needed.',
  }),
  issueBinding({
    id: 'pr-qwen-original-review-3001',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-qwen-3001-pr-evidence.mjs',
    stages: PR,
    issues: [3001],
    codec: 'qwen-3001',
    codec_stage: 'pre-merge',
    anchor_sha: '2d6f729b94cf4b8a0db73d9c5a60fd1284dd79ed',
    field: 'verified_qwen_3001_original_review',
    deletion_condition: 'Retire only after #3001 historical proof replay is no longer needed.',
  }),
  issueBinding({
    id: 'pr-browser-repair-4117',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/acceptance-4117-pr-evidence.mjs',
    stages: PR,
    issues: [4117],
    codec: 'pr-browser-repair',
    codec_stage: 'pr',
    anchor_sha: '8dc5f69a14949a99bbc2e9310c8d2f3554c12c30',
    field: 'verified_4117_pr_regression',
    requires: ['workspace', 'token'],
    deletion_condition: 'Retire only after #4117 historical proof replay is no longer needed.',
  }),
  issueBinding({
    id: 'pr-pages-protocol-3195',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pr-pages-e2e-evidence.mjs',
    stages: PR,
    issues: [3195],
    codec: 'pr-pages-protocol',
    codec_stage: 'pre-merge',
    field: 'verified_pr_pages_protocol_reference',
    requires: ['workspace', 'token'],
    deletion_condition: 'Retire only after #3195 historical proof replay is no longer needed.',
  }),
  issueBinding({
    id: 'pr-pages-migration-4448',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pr-pages-migration-evidence.mjs',
    stages: PR,
    issues: [4448],
    codec: 'pr-pages-migration',
    codec_stage: 'pr',
    field: 'verified_pr_pages_migration_v1',
    requires: ['workspace', 'token'],
    evidence_kind: 'pages-migration',
    deletion_condition: 'Promote to a generic CI/Pages provider when the standalone Pages lane becomes a reusable PR target.',
  }),
  issueBinding({
    id: 'reporter-e2e-rerun-1725',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/acceptance-ci-evidence.mjs',
    stages: POST,
    issues: [1725],
    codec: 'reporter-e2e-rerun',
    field: 'historicalReporterE2eRerun',
    deletion_condition: 'Retire only after #1725 historical reporter rerun replay is no longer needed.',
  }),
  issueBinding({
    id: 'telemetry-recovery-1749',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-telemetry-recovery-proof.mjs',
    stages: POST,
    issues: [1749],
    codec: 'telemetry-recovery',
    field: 'historicalRecovery',
    deletion_condition: 'Retire only after #1749 historical recovery replay is no longer needed.',
  }),
  issueBinding({
    id: 'workflow-regressions-1749',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-telemetry-regression-proof.mjs',
    stages: POST,
    issues: [1749],
    codec: 'workflow-regressions',
    field: 'historicalRegressions',
    deletion_condition: 'Retire only after #1749 historical workflow regression replay is no longer needed.',
  }),
  issueBinding({
    id: 'pr-original-staging-batch-2984',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-staging-batch-pr-evidence.mjs',
    stages: PR,
    issues: [2984],
    codec: 'original-staging-pr',
    codec_stage: 'pr',
    anchor_sha: '91af0907d508224d55e469adfa6442f440b70432',
    field: 'verified_original_staging_integration_pr',
    deletion_condition: 'Retire only after #2984 historical replay compatibility is no longer needed.',
  }),

  // ------------------------------------------------- Store / provider history
  issueBinding({
    id: 'run-store-fixture-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-run-store-fixture-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'run-store-fixture',
    field: 'verified_run_store_fixture_evidence',
  }),
  issueBinding({
    id: 'run-store-agent-fixture-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-run-store-agent-fixture-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'run-store-agent-fixture',
    field: 'authenticated_agent_store_disposable_fixture',
  }),
  issueBinding({
    id: 'run-store-cas-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-run-store-cas-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'run-store-cas',
    field: 'authenticated_run_store_cas_matrix',
  }),
  issueBinding({
    id: 'run-store-checkpoint-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-run-store-checkpoint-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'run-store-checkpoint',
    field: 'authenticated_run_store_external_checkpoint',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'run-store-audit-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-run-store-audit-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'run-store-audit',
    field: 'authenticated_run_store_integrity_audit',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'run-store-five-mode-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-run-store-five-mode-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'run-store-five-mode',
    field: 'authenticated_run_store_five_mode_readback',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'metrics-replay-lineage-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-metrics-replay-proof.mjs',
    stages: POST,
    issues: [1690],
    codec: 'metrics-replay-lineage',
    field: 'authenticated_metrics_replay_lineage',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'metrics-replay-denials-1690',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-ci-evidence.mjs',
    stages: POST,
    issues: [1690],
    codec: 'metrics-replay-denials',
    field: 'verified_metrics_replay_denials',
  }),
  issueBinding({
    id: 'metrics-replay-denials-1853',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-ci-evidence.mjs',
    stages: POST,
    issues: [1853],
    codec: 'metrics-replay-denials',
    field: 'verified_metrics_replay_denials',
  }),
  issueBinding({
    id: 'metrics-replay-admission-2741',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-metrics-replay-proof.mjs',
    stages: POST,
    issues: [2741],
    codec: 'metrics-replay-admission',
    field: 'authenticated_metrics_replay_admission',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'development-readback-2010',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-development-readback.mjs',
    stages: STAGING_OR_POST,
    issues: [2010],
    codec: 'development-readback',
    field: 'verified_development_checkpoint_readbacks',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'development-readback-2038',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-development-readback.mjs',
    stages: POST,
    issues: [2038],
    codec: 'development-readback',
    field: 'verified_development_checkpoint_readbacks',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'development-readback-2041',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-development-readback.mjs',
    stages: POST,
    issues: [2041],
    codec: 'development-readback',
    field: 'verified_development_checkpoint_readbacks',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'development-readback-2045',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-development-readback.mjs',
    stages: POST,
    issues: [2045],
    codec: 'development-readback',
    field: 'verified_development_checkpoint_readbacks',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'development-readback-2063',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-development-readback.mjs',
    stages: POST,
    issues: [2063],
    codec: 'development-readback',
    field: 'verified_development_checkpoint_readbacks',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'qwen-chain-2817',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-qwen-chain-evidence.mjs',
    stages: POST,
    issues: [2817],
    codec: 'qwen-chain',
    field: 'authenticated_qwen_chain_fixture',
    requires: ['workspace', 'metricsRoot'],
  }),
  issueBinding({
    id: 'qwen-3433-2817',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-qwen-3433-recovery.mjs',
    stages: POST,
    issues: [3433],
    codec: 'qwen-3433',
    field: 'authenticated_qwen_3433_recovery',
  }),
  issueBinding({
    id: 'qwen-4174-4174',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-qwen-4174-recovery.mjs',
    stages: POST,
    issues: [4174],
    codec: 'qwen-4174',
    field: 'verified_qwen_4174_source_recovery',
  }),
  issueBinding({
    id: 'qwen-4192-4192',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-qwen-4192-premodel-recovery.mjs',
    stages: POST,
    issues: [4192],
    codec: 'qwen-4192',
    field: 'verified_qwen_4192_reviewer_premodel_recovery',
  }),
  issueBinding({
    id: 'qwen-4012-4012',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-qwen-4012-reviewer-history.mjs',
    stages: POST,
    issues: [4012],
    codec: 'qwen-4012',
    field: 'verified_qwen_4012_composite_reviewer',
  }),
  issueBinding({
    id: 'metrics-4342-audit',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-4342-metrics-evidence.mjs',
    stages: POST,
    issues: [4342],
    codec: 'metrics-4342-audit',
    field: 'verified_4342_audit_metrics',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'metrics-4342-downstream',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-4342-downstream-evidence.mjs',
    stages: POST,
    issues: [4342],
    codec: 'metrics-4342-downstream',
    field: 'verified_4342_poststore_delivery',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'metrics-4342-history',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/acceptance-4342-historical-evidence.mjs',
    stages: POST,
    issues: [4342],
    codec: 'metrics-4342-history',
    field: 'verified_4342_historical_metrics',
    requires: ['workspace', 'metricsRoot'],
  }),

  // ----------------------------------------------------------- Git / lineage
  issueBinding({
    id: 'issue-audit-2824',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-issue-audit-readback.mjs',
    stages: POST,
    issues: [2824],
    codec: 'issue-audit',
    field: 'authenticated_issue_audit_readback',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'issue-audit-sidebar-2855',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-issue-audit-readback.mjs',
    stages: POST,
    issues: [2855],
    codec: 'issue-audit-sidebar',
    field: 'authenticated_issue_audit_repair_readback',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'issue-audit-3843',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-issue-audit-readback.mjs',
    stages: POST,
    issues: [3843],
    codec: 'issue-audit-3843',
    field: 'authenticated_issue_audit_3843_readback',
    anchor_sha: 'e50fa7672740164222c1168416c1e5784927847a',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'convergence-writer-4059',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-convergence-writer-4137.mjs',
    stages: POST,
    issues: [4059, 4477],
    codec: 'convergence-writer',
    field: 'authenticated_convergence_writer_4059',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'conflict-probe-4124',
    family: 'git.lineage',
    provider: 'git.lineage',
    owner: 'scripts/acceptance-conflict-probe-4124-evidence.mjs',
    stages: POST,
    issues: [4124],
    codec: 'conflict-probe',
    field: 'verified_conflict_probe_4124',
    anchor_sha: 'a4466180141c1a37083fc6a5aa3aed01de04b525',
  }),

  // ------------------------------------------------------- Deployment / Pages
  issueBinding({
    id: 'staging-batch-proof-3072',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-staging-history-proof.mjs',
    stages: ['staging'],
    issues: [3072],
    codec: 'staging-batch-proof',
    field: 'historical_staging_batch_proof',
    requires: ['issueBody'],
  }),
  issueBinding({
    id: 'staging-acr-2225',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-staging-acr-readback.mjs',
    stages: STAGING_OR_POST,
    issues: [2225],
    codec: 'staging-acr',
    field: 'verified_staging_acr_readback',
    anchor_sha: '1790d9fc08ae6f6f97028e53d99f1687e4de40bd',
  }),
  issueBinding({
    id: 'pages-agent-observation-1907',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-deployment-receipt.mjs',
    stages: POST,
    issues: [1907],
    codec: 'pages-observation',
    field: 'verified_public_pages_agent_observations',
  }),
  issueBinding({
    id: 'pages-e2e-observation-1946',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-e2e-readback.mjs',
    stages: POST,
    issues: [1946],
    codec: 'pages-e2e',
    field: 'verified_public_pages_e2e_observations',
  }),
  issueBinding({
    id: 'pages-e2e-observation-1977',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-e2e-readback.mjs',
    stages: POST,
    issues: [1977],
    codec: 'pages-e2e',
    field: 'verified_public_pages_e2e_observations',
  }),
  issueBinding({
    id: 'pages-workflow-2056',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-workflow-receipt.mjs',
    stages: POST,
    issues: [2056],
    codec: 'pages-workflow',
    field: 'verified_public_pages_workflow_publications',
  }),
  issueBinding({
    id: 'pages-workflow-2073',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-workflow-receipt.mjs',
    stages: POST,
    issues: [2073],
    codec: 'pages-workflow',
    field: 'verified_public_pages_workflow_publications',
  }),
  issueBinding({
    id: 'pages-lineage-3042',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-lineage-readback.mjs',
    stages: POST,
    issues: [3042],
    codec: 'pages-lineage',
    field: 'verified_public_pages_lineage_observations',
  }),
  issueBinding({
    id: 'pages-migration-publication-4448',
    family: 'deployment.lane',
    provider: 'deployment.lane',
    owner: 'scripts/acceptance-pages-migration-publication.mjs',
    stages: POST,
    issues: [4448],
    codec: 'pages-migration-publication',
    field: 'verified_public_pages_migration_publications',
  }),

  // -------------------------------------------------------------- Case / E2E
  issueBinding({
    id: 'e2e-wake-1850',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/acceptance-postrun-e2e-receipt.mjs',
    stages: POST,
    issues: [1850],
    codec: 'e2e-wake',
    field: 'authenticated_post_e2e_wake_receipts',
  }),
  issueBinding({
    id: 'routing-proof-2018',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/acceptance-routing-proof.mjs',
    stages: POST,
    issues: [2018],
    codec: 'routing-proof',
    field: 'authenticated_acceptance_route_observations',
  }),
  issueBinding({
    id: 'bug-completion-1818',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/acceptance-bug-bootstrap-receipt.mjs',
    stages: POST,
    issues: [1818],
    codec: 'bug-completion',
    field: 'related_bug_completion_evidence',
  }),
  issueBinding({
    id: 'browser-design-history-1876',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/acceptance-browser-design-history.mjs',
    stages: POST,
    issues: [1876],
    codec: 'browser-design-history',
    field: 'historical_browser_design_regressions',
  }),

  // --------------------------------------------------- Knowledge / publication
  issueBinding({
    id: 'knowledge-publication-2358',
    family: 'knowledge.publication',
    provider: 'knowledge.publication',
    owner: 'scripts/acceptance-knowledge-publisher-evidence.mjs',
    stages: POST,
    issues: [2358, 3156, 3224, 4113, 4118],
    codec: 'knowledge-publication',
    field: 'verified_knowledge_publisher_publication',
  }),
  issueBinding({
    id: 'knowledge-proposal-cleanup-3773',
    family: 'knowledge.publication',
    provider: 'knowledge.publication',
    owner: 'scripts/acceptance-knowledge-proposal-cleanup-evidence.mjs',
    stages: POST,
    issues: [3773],
    codec: 'knowledge-proposal-cleanup',
    field: 'verified_knowledge_proposal_cleanup',
  }),
  issueBinding({
    id: 'knowledge-writer-2358',
    family: 'knowledge.publication',
    provider: 'knowledge.publication',
    owner: 'scripts/acceptance-knowledge-writer-2358.mjs',
    stages: POST,
    issues: [2358],
    codec: 'knowledge-writer-2358',
    field: 'verified_knowledge_writer_policy_2358',
  }),
  issueBinding({
    id: 'knowledge-sandbox-3145',
    family: 'knowledge.publication',
    provider: 'knowledge.publication',
    owner: 'scripts/acceptance-knowledge-sandbox-3145.mjs',
    stages: POST,
    issues: [3145, 3235],
    codec: 'knowledge-sandbox-3145',
    field: 'verified_knowledge_sandbox_pages_3145',
  }),

  // ------------------------------------------------- Artifact / provenance
  issueBinding({
    id: 'ci-cost-study-1876',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-ci-cost-study.mjs',
    stages: POST,
    issues: [1876],
    codec: 'ci-cost-study',
    field: 'verified_ci_cost_study',
  }),
  issueBinding({
    id: 'toolchain-4160',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-toolchain-4160-evidence.mjs',
    stages: POST,
    issues: [4160],
    codec: 'toolchain-4160',
    field: 'verified_toolchain_4160_readback',
  }),
  issueBinding({
    id: 'toolchain-4241',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-toolchain-4241-evidence.mjs',
    stages: POST,
    issues: [4241, 4297],
    codec: 'toolchain-4241',
    field: 'verified_toolchain_4241_readback',
  }),
  issueBinding({
    id: 'external-runtime-5095',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-external-runtime-5095-5096.mjs',
    stages: POST,
    issues: [5095],
    codec: 'external-runtime-5095',
    field: 'verified_external_runtime_receipts_5095',
    anchor_sha: '09aa1984b0aa50d54eb4449aac2b2057c0f6977e',
  }),
  issueBinding({
    id: 'external-runtime-5096',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-external-runtime-5095-5096.mjs',
    stages: POST,
    issues: [5096],
    codec: 'external-runtime-5096',
    field: 'verified_external_runtime_receipts_5096',
    anchor_sha: '09aa1984b0aa50d54eb4449aac2b2057c0f6977e',
  }),
  issueBinding({
    id: 'external-runtime-5554',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-external-runtime-5554.mjs',
    stages: POST,
    issues: [5554],
    codec: 'external-runtime-5554',
    field: 'verified_external_runtime_receipts_5554',
    anchor_sha: 'be7b6400d0b20a8212453a0d97d1962889e1d3b6',
  }),
  issueBinding({
    id: 'external-runtime-5546',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-external-runtime-5546.mjs',
    stages: POST,
    issues: [5546],
    codec: 'external-runtime-5546',
    field: 'verified_external_runtime_receipts_5546',
    anchor_sha: 'be7b6400d0b20a8212453a0d97d1962889e1d3b6',
  }),
  issueBinding({
    id: 'replacement-4253',
    family: 'artifact.provenance',
    provider: 'artifact.provenance',
    owner: 'scripts/acceptance-replacement-4253-readback.mjs',
    stages: POST,
    issues: [4253],
    codec: 'replacement-4253',
    field: 'verified_independent_replacement_4253',
    requires: ['workspace'],
  }),
  issueBinding({
    id: 'quality-probe-4672',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/acceptance-quality-probe-4672.mjs',
    stages: POST,
    issues: [4672],
    codec: 'quality-probe-4672',
    field: 'verified_quality_probe_4672',
    anchor_sha: '0c5aef6a09a23fa228a141409cc0b2aee1363dba',
  }),
  // #5269/#5273 SC-02 closure readback: Case Ingest run 48658972640/4 job
  // 149589495659 checked out 56479f5c and emitted the real closure action.
  issueBinding({
    id: 'closure-readback-5269',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/closure-readback.mjs',
    stages: POST,
    issues: [5269],
    codec: 'closure-readback',
    field: 'verified_closure_readback',
    anchor_sha: '56479f5ce8d62dd2e0e9c43ae96eb18d5322cc8b',
    observation: {
      repository: 'BestNathan/nession',
      runId: 48658972640,
      attempt: 4,
      jobId: 149589495659,
      workflowPath: '.github/workflows/acceptance-case-ingest.yml',
      event: 'workflow_run',
      headSha: 'd9665320d65757eadb8bb3ee43d60fc7391e112a',
      headBranch: 'main',
      jobName: 'ingest',
      requiredSteps: [
        'Checkout trusted ingestion tooling',
        'Self-test trusted ingestion',
        'Validate and prepare immutable records',
        'Project only currently eligible results',
      ],
      projection: 'runs/2026-12-10/48658226601-1/5169/SC-03.json',
      closure: {
        action: 'closed',
        reason: 'accepted SCs and merged implementation PRs',
        prs: [5247, 5241, 5180, 5258],
      },
    },
  }),
  issueBinding({
    id: 'closure-readback-5273',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/closure-readback.mjs',
    stages: POST,
    issues: [5273],
    codec: 'closure-readback',
    field: 'verified_closure_readback',
    anchor_sha: '56479f5ce8d62dd2e0e9c43ae96eb18d5322cc8b',
    observation: {
      repository: 'BestNathan/nession',
      runId: 48658972640,
      attempt: 4,
      jobId: 149589495659,
      workflowPath: '.github/workflows/acceptance-case-ingest.yml',
      event: 'workflow_run',
      headSha: 'd9665320d65757eadb8bb3ee43d60fc7391e112a',
      headBranch: 'main',
      jobName: 'ingest',
      requiredSteps: [
        'Checkout trusted ingestion tooling',
        'Self-test trusted ingestion',
        'Validate and prepare immutable records',
        'Project only currently eligible results',
      ],
      projection: 'runs/2026-12-10/48658226601-1/5169/SC-03.json',
      closure: {
        action: 'closed',
        reason: 'accepted SCs and merged implementation PRs',
        prs: [5247, 5241, 5180, 5258],
      },
    },
  }),
  // Original protected Main Actions receipts for Pages attempt isolation and
  // cache reuse. The reader verifies these locators and markers against GitHub.
  binding({
    id: 'pages-attempt-and-cache-history',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/workflow-job.mjs',
    stages: POST,
    codec: 'workflow-job-log',
    field: 'verified_historical_workflow_jobs',
    anchor_sha: '5fe11fab5d95fc072148f99d1d6f668161c6e161',
    observation: {
      workflowPath: '.github/workflows/deploy-pages.yml',
      event: 'push',
      jobs: [
        {
          label: 'warm_build_1', runId: 44472619444, attempt: 1, jobId: 135385510008,
          headSha: '5fe11fab5d95fc072148f99d1d6f668161c6e161', jobName: 'Build independent Pages',
          markers: {
            build_started: {
              step: 'Build sanitized static Pages artifact',
              text: 'node pages/scripts/build.mjs',
            },
            artifact_generated: {
              step: 'Build sanitized static Pages artifact', prefix: true,
              text: 'Public Pages artifact: ',
            },
            registry_index_update: {
              step: 'Build sanitized static Pages artifact', optional: true,
              text: '    Updating crates.io index',
            },
            registry_download: {
              step: 'Build sanitized static Pages artifact', prefix: true, optional: true,
              text: ' Downloading crates',
            },
            exact_cache_hit: {
              step: 'Restore trusted main Pages Cargo cache',
              text: 'Cache hit for: pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
            },
            cache_restored: {
              step: 'Restore trusted main Pages Cargo cache',
              text: 'Cache restored from key: pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
              value: 'pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
            },
            attempt_artifact_uploaded: {
              step: 'Upload standalone Pages',
              text: 'Artifact github-pages-1.zip successfully finalized. Artifact ID 14505500172',
              value: 'github-pages-1',
            },
            uploaded_artifact_id: {
              step: 'Upload standalone Pages',
              text: 'Artifact github-pages-1.zip successfully finalized. Artifact ID 14505500172',
              value: '14505500172',
            },
          },
          interval: {start: 'build_started', finish: 'artifact_generated'},
        },
        {
          label: 'publish_1', runId: 44472619444, attempt: 1, jobId: 135386090727,
          headSha: '5fe11fab5d95fc072148f99d1d6f668161c6e161', jobName: 'Publish independent Pages',
          markers: {
            deployed_artifact: {
              step: 'Deploy GitHub Pages',
              text: '  artifact_name: github-pages-1',
              value: 'github-pages-1',
            },
            deploy_succeeded: {
              step: 'Deploy GitHub Pages',
              text: 'Reported success!',
            },
            public_protocol_digest_verified: {
              step: 'Verify public site URL and exact deployed main SHA',
              text: 'Public Protocol Documents verified: main_sha=5fe11fab5d95fc072148f99d1d6f668161c6e161 protocols=132 json_sha256=54b18f6c903084ea1d4737a0e38c74ad97ed277db53729f4a3082f58974e1303',
              value: '54b18f6c903084ea1d4737a0e38c74ad97ed277db53729f4a3082f58974e1303',
            },
            public_topology_digest_verified: {
              step: 'Verify public site URL and exact deployed main SHA', prefix: true,
              text: 'Public Workflow topology verified: main_sha=5fe11fab5d95fc072148f99d1d6f668161c6e161, nodes=27, json_sha256=05a959c39cdbbe5bb6f98d227bb92fad15c2b17ee97b15a7afab98249db36481, html_sha256=',
              value: '05a959c39cdbbe5bb6f98d227bb92fad15c2b17ee97b15a7afab98249db36481',
            },
          },
        },
        {
          label: 'warm_build_2', runId: 44472619444, attempt: 2, jobId: 135388184418,
          headSha: '5fe11fab5d95fc072148f99d1d6f668161c6e161', jobName: 'Build independent Pages',
          markers: {
            build_started: {
              step: 'Build sanitized static Pages artifact',
              text: 'node pages/scripts/build.mjs',
            },
            artifact_generated: {
              step: 'Build sanitized static Pages artifact', prefix: true,
              text: 'Public Pages artifact: ',
            },
            registry_index_update: {
              step: 'Build sanitized static Pages artifact', optional: true,
              text: '    Updating crates.io index',
            },
            registry_download: {
              step: 'Build sanitized static Pages artifact', prefix: true, optional: true,
              text: ' Downloading crates',
            },
            exact_cache_hit: {
              step: 'Restore trusted main Pages Cargo cache',
              text: 'Cache hit for: pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
            },
            cache_restored: {
              step: 'Restore trusted main Pages Cargo cache',
              text: 'Cache restored from key: pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
              value: 'pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
            },
            attempt_artifact_uploaded: {
              step: 'Upload standalone Pages',
              text: 'Artifact github-pages-2.zip successfully finalized. Artifact ID 14505865725',
              value: 'github-pages-2',
            },
            uploaded_artifact_id: {
              step: 'Upload standalone Pages',
              text: 'Artifact github-pages-2.zip successfully finalized. Artifact ID 14505865725',
              value: '14505865725',
            },
          },
          interval: {start: 'build_started', finish: 'artifact_generated'},
        },
        {
          label: 'publish_2', runId: 44472619444, attempt: 2, jobId: 135388827353,
          headSha: '5fe11fab5d95fc072148f99d1d6f668161c6e161', jobName: 'Publish independent Pages',
          markers: {
            deployed_artifact: {
              step: 'Deploy GitHub Pages',
              text: '  artifact_name: github-pages-2',
              value: 'github-pages-2',
            },
            deploy_succeeded: {
              step: 'Deploy GitHub Pages',
              text: 'Reported success!',
            },
            public_protocol_digest_verified: {
              step: 'Verify public site URL and exact deployed main SHA',
              text: 'Public Protocol Documents verified: main_sha=5fe11fab5d95fc072148f99d1d6f668161c6e161 protocols=132 json_sha256=78598c5444ba3e84f29b1d12624662cc7a581b04f4850994085bb484e9c3d0ce',
              value: '78598c5444ba3e84f29b1d12624662cc7a581b04f4850994085bb484e9c3d0ce',
            },
            public_topology_digest_verified: {
              step: 'Verify public site URL and exact deployed main SHA', prefix: true,
              text: 'Public Workflow topology verified: main_sha=5fe11fab5d95fc072148f99d1d6f668161c6e161, nodes=27, json_sha256=366e2ce02cc654ebc58e0dc5e29ae721d4ff9dfe0fba5e1491bc729c384aa9f1, html_sha256=',
              value: '366e2ce02cc654ebc58e0dc5e29ae721d4ff9dfe0fba5e1491bc729c384aa9f1',
            },
          },
        },
        {
          label: 'cold_build', runId: 44469360725, attempt: 1, jobId: 135374780611,
          headSha: 'd496889575c10891d251f2a642eeddde6309b922', jobName: 'Build independent Pages',
          markers: {
            build_started: {
              step: 'Build sanitized static Pages artifact',
              text: 'node pages/scripts/build.mjs',
            },
            artifact_generated: {
              step: 'Build sanitized static Pages artifact', prefix: true,
              text: 'Public Pages artifact: ',
            },
            registry_index_update: {
              step: 'Build sanitized static Pages artifact', optional: true,
              text: '    Updating crates.io index',
            },
            registry_download: {
              step: 'Build sanitized static Pages artifact', prefix: true, optional: true,
              text: ' Downloading crates',
            },
            cache_miss: {
              step: 'Restore trusted main Pages Cargo cache', prefix: true,
              text: 'Cache not found for input keys: pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9,',
              value: 'pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
            },
            cache_saved: {
              step: 'Post Restore trusted main Pages Cargo cache',
              text: 'Cache saved with key: pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
              value: 'pages-main-cargo-v2-Linux-X64-01df421a0f97d6a98714928900a692dd0c7db3a60f7d6d3bf17dee0072ae61b9',
            },
          },
          interval: {start: 'build_started', finish: 'artifact_generated'},
        },
      ],
    },
  }),
  // ------------------------------------------ Closure / lifecycle readback
  // #4984 SC-01: trusted-main closure replay of #4949 after GitHub removed the
  // live PR association. Acceptance / Orchestrator run 47328794004/2 job
  // 145041993758 checked out the #4987 repair merge 038b0662 from protected
  // main and printed the closed decision for #4949. The generic
  // closure-readback codec re-authenticates that exact Run/Attempt/Job plus
  // the required successful steps plus this checkout and the closure line.
  issueBinding({
    id: 'closure-readback-4984',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/closure-readback.mjs',
    stages: POST,
    issues: [4984],
    codec: 'closure-readback',
    field: 'verified_closure_readback',
    anchor_sha: '038b06626c5e1a54f6bb63241a0be82592e80339',
    observation: {
      repository: 'BestNathan/nession',
      runId: 47328794004,
      attempt: 2,
      jobId: 145041993758,
      workflowPath: '.github/workflows/acceptance-orchestrator.yml',
      event: 'pull_request_target',
      headSha: '767ede0cfb59d6381d22a0ac6796d817690054e4',
      headBranch: 'docs/4949-acceptance-readback',
      jobName: 'reconcile-merged-pr',
      requiredSteps: [
        'Checkout trusted lifecycle owner',
        'Verify deterministic lifecycle policy',
        'Reconcile Issues associated with the merged PR',
      ],
      closure: {
        issue: 4949,
        action: 'closed',
        reason: 'accepted SCs and merged implementation PRs',
        prs: [4974, 4951, 4980, 4971],
      },
    },
  }),
  // #5231 SC-05: post-#5326 registry-free protected Main policy readback.
  // Exact Main push 9726e281 run 49461866894/1 (126 Gates) and subsequent
  // ordinary PR #5347 run 49463358739/1 (84 Gates, base/policy 9726e281)
  // archive quality-policy pin sha=9726e281. The sanitized owner configuration
  // readback is pinned by Git blob 2fa82f8d and SHA-256 e96bfeb5 on protected
  // Main; required contexts stay rust-check, web-check, and
  // nession/convergence-qualification with no ruleset or privilege change.
  issueBinding({
    id: 'quality-policy-readback-5231',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/acceptance-quality-policy-readback.mjs',
    stages: POST,
    issues: [5231],
    codec: 'quality-policy-readback',
    field: 'verified_quality_policy_readback',
    anchor_sha: '9726e28103d87579d40542f43a52c53788097902',
    observation: {
      repository: 'BestNathan/nession',
      main: {
        head: '9726e28103d87579d40542f43a52c53788097902',
        base: '429f38ccb2bfbe3d56befcadadbebc8d5d15a1d2',
        runId: '49461866894',
        attempt: '1',
        reportDigest: '9e17aa4ef7ca47b4e0ae1c5a2ce1a23efbfd28ddc13f0479ed8abaadd5e597e4',
        selected: 126,
        planArtifactId: 16841464465,
        planArtifactDigest: 'sha256:ffe4c007763ce8ad6a1938aac06bc77b66cc0be5e1df1285c9e6681f65e243ab',
        pinArtifactId: 16842652035,
        pinArtifactDigest: 'sha256:a63b36ad3204bc626b31f91060b497873313e852ce349096a6d983ffc699439f',
      },
      pull: {
        prNumber: 5347,
        runId: '49463358739',
        attempt: '1',
        head: 'a9b9f914748ac2cdb8eea4e45684f7c7196aa664',
        base: '9726e28103d87579d40542f43a52c53788097902',
        policySha: '9726e28103d87579d40542f43a52c53788097902',
        reportDigest: '2a0ecffa06c883b2f0c2f2dfdee00ae677ab35a3a18d009805194fc1656a7a2d',
        selected: 84,
        planArtifactId: 16842548348,
        pinArtifactId: 16843152669,
        pinArtifactDigest: 'sha256:d6862ecf7d659d924712cd3632c07f0141e521d25661e7d460cefd1295bf309d',
      },
      receipt: {
        path: 'docs/engineering/receipts/5231-quality-policy-configuration-readback.json',
        issue: 5231,
        blobSha: '2fa82f8d108f135decbeedaab0d331650d406dbc',
        sha256: 'e96bfeb5c0ee35335ce773552787d95d33e4d4ec196a80035826a811f90bbcd9',
        observedMainSha: 'ee91955f9cd424471edcef8f1c0e03bc90e800b6',
        configuration: {
          required_status_checks: {
            strict: true,
            contexts: ['rust-check', 'web-check', 'nession/convergence-qualification'],
            checks: [
              {context: 'rust-check', app_id: 15368},
              {context: 'web-check', app_id: 15368},
              {context: 'nession/convergence-qualification', app_id: 15368},
            ],
          },
          required_pull_request_reviews: {
            dismiss_stale_reviews: false,
            require_code_owner_reviews: false,
            require_last_push_approval: false,
            required_approving_review_count: 0,
          },
          required_signatures: false,
          enforce_admins: true,
          required_linear_history: false,
          allow_force_pushes: false,
          allow_deletions: false,
          block_creations: false,
          required_conversation_resolution: false,
          lock_branch: false,
          allow_fork_syncing: false,
          restrictions: null,
        },
        rules: [],
      },
    },
  }),
  // #5311 SC-02: trusted-main hosted read-only reproduction of the production
  // PR Quality association reader with reviewed historical rows explicitly
  // withheld. Target run 48599250983/attempt 1 (intermediate accepted head
  // 40825e874...) authenticates by deriving the merged PR association and the
  // sealed quality-impact artifact 16431475566; the authenticated unmerged
  // control head fc83dfe7... has no live or merged association and returns
  // pending. No anchor SHA: the codec requires the exact target to be in live
  // protected Main lineage and records the target Main SHA in the receipt.
  issueBinding({
    id: 'quality-association-readback-5311',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/quality-association-readback.mjs',
    stages: POST,
    issues: [5311],
    codec: 'quality-association-readback',
    field: 'verified_quality_association_reproduction',
    observation: {
      repository: 'BestNathan/nession',
      target: {
        runId: 48599250983,
        attempt: 1,
        head: '40825e87457d23a16e126ab6cdbb6a09de493ee2',
        artifactId: 16431475566,
        artifactName: 'quality-impact-48599250983-1',
        artifactDigest: 'sha256:5999c31d9e7807a939a973103c6b0658829c534e632b06398ec001a8ff8a323c',
        planDigest: '232250c76636d7b4c38c65cd58919b23aedce59c19614d97ea426961e215598d',
        scopeJobId: 149340529634,
        verifierJobId: 149342383380,
        gateCount: 79,
      },
      control: {
        runId: 48049010183,
        attempt: 1,
        head: 'fc83dfe7cb26a1d262121e429960ea29a193fe4c',
        expectedReason: 'missing or duplicate exact merged PR association',
      },
    },
  }),

  issueBinding({
    id: 'merge-admission-readback-5383',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/protected-admission-readback.mjs',
    stages: POST,
    issues: [5383],
    codec: 'protected-admission',
    field: 'verified_protected_merge_admission',
    anchor_sha: 'e938434b823f1db79c1eea421273566e1c655dcc',
    observation: {
      pull: 5417,
      head: '613f29753c59332e4fbf27c7a9760b15a20437c1',
      quality: {run: 49854271677, attempt: 1},
      convergence: {run: 49854272165, attempt: 1, status: 61784413500},
      protectionAppId: 15368,
      pendingClosure: {
        repository: 'BestNathan/nession',
        runId: 49855484896,
        attempt: 1,
        jobId: 153626177965,
        workflowPath: '.github/workflows/acceptance-orchestrator.yml',
        event: 'pull_request_target',
        headSha: '613f29753c59332e4fbf27c7a9760b15a20437c1',
        headBranch: 'docs/5383-sc02',
        jobName: 'reconcile-merged-pr',
        requiredSteps: [
          'Checkout trusted lifecycle owner',
          'Verify deterministic lifecycle policy',
          'Reconcile Issues associated with the merged PR',
        ],
        closure: {"issue":5383,"action":"pending","reason":"canonical closure validation: SC-01 is not checked; SC-01 result is Pending; expected Pass or N/A before closure; SC-02 is not checked; SC-02 result is Pending; expected Pass or N/A before closure; SC-02 must include concrete acceptance evidence; SC-03 is not checked; SC-03 result is Pending; expected Pass or N/A before closure; SC-04 is not checked; SC-04 result is Pending; expected Pass or N/A before closure; SC-04 must include concrete acceptance evidence; SC-05 is not checked; SC-05 result is Pending; expected Pass or N/A before closure; SC-05 must include concrete acceptance evidence; SC-06 is not checked; SC-06 result is Pending; expected Pass or N/A before closure; SC-07 is not checked; SC-07 result is Pending; expected Pass or N/A before closure","prs":[]},
      },
    },
  }),
  issueBinding({
    id: 'merge-admission-controls-5383',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/protected-admission-readback.mjs',
    stages: POST,
    issues: [5383],
    codec: 'protected-admission-controls',
    field: 'verified_protected_merge_controls',
    anchor_sha: 'e938434b823f1db79c1eea421273566e1c655dcc',
    observation: {
      failed: {pull: 5319, run: 48793015216, attempt: 1,
        head: '000d2f76ef438f4d771ebbc522f6561069695c96'},
      fixture: {run: 49950937975, attempt: 1,
        head: 'ca19de4afc769c1013b4cfa83716c23710dba662'},
    },
  }),
  issueBinding({
    id: 'lifecycle-reconcile-recovery-5383',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/deployment-lifecycle-readback.mjs',
    stages: POST, issues: [5383],
    codec: 'deployment-lifecycle-recovery', field: 'verified_deployment_lifecycle_recovery',
    anchor_sha: 'a36a3651053df474338407b6b40689033dca9f8d',
    observation: {
      pending: {
        repository: 'BestNathan/nession', runId: 49995405062, attempt: 1, jobId: 154108875890,
        workflowPath: '.github/workflows/acceptance-orchestrator.yml',
        event: 'pull_request_target', headSha: 'aa79a9ecbcfee0f099254a42bdc325b9a2cc7474',
        headBranch: 'feat/5383-staging-mcp-evidence', jobName: 'reconcile-merged-pr',
        checkout: '2b141960799babcdde37422f6730757d226cbcdf',
        requiredSteps: ['Checkout trusted lifecycle owner', 'Verify deterministic lifecycle policy',
          'Reconcile Issues associated with the merged PR'],
        closure: {issue: 5383, action: 'pending',
          reason: 'canonical closure validation: SC-04 is not checked; SC-04 result is Pending; expected Pass or N/A before closure; SC-06 is not checked; SC-06 result is Pending; expected Pass or N/A before closure; SC-07 is not checked; SC-07 result is Pending; expected Pass or N/A before closure',
          prs: []},
      },
      stale: {
        repository: 'BestNathan/nession', runId: 50011909776, attempt: 1, jobId: 154163360600,
        workflowPath: '.github/workflows/acceptance-case-ingest.yml', event: 'workflow_run',
        headSha: 'a36a3651053df474338407b6b40689033dca9f8d', headBranch: 'main', jobName: 'ingest',
        checkout: 'a36a3651053df474338407b6b40689033dca9f8d',
        requiredSteps: ['Validate and prepare immutable records', 'Verify immutable Git bytes before uploading Run Store receipts',
          'Project only currently eligible results'],
        projection: 'runs/2026-12-17/50011081549-1/5383/SC-06.json',
        closure: {projected: false, reason: 'deployed Case GitOps revision is stale'},
      },
      recovered: {
        repository: 'BestNathan/nession', runId: 50012977878, attempt: 1, jobId: 154166971480,
        workflowPath: '.github/workflows/acceptance-case-ingest.yml', event: 'workflow_run',
        headSha: 'a36a3651053df474338407b6b40689033dca9f8d', headBranch: 'main', jobName: 'ingest',
        checkout: 'a36a3651053df474338407b6b40689033dca9f8d',
        requiredSteps: ['Validate and prepare immutable records', 'Verify immutable Git bytes before uploading Run Store receipts',
          'Project only currently eligible results'],
        projection: 'runs/2026-12-17/50012304186-1/5383/SC-06.json',
        closure: {action: 'pending',
          reason: 'canonical closure validation: SC-04 is not checked; SC-04 result is Pending; expected Pass or N/A before closure; SC-07 is not checked; SC-07 result is Pending; expected Pass or N/A before closure',
          prs: []},
      },
      denied: {run: 49992448445, attempt: 1, job: 154099873406, conclusion: 'failure',
        head: 'f1d7fa88ecfc9c75d42ee1139bc57d214aa74944'},
      rollout: {run: 49992919275, attempt: 1, job: 154100640172, conclusion: 'success',
        head: 'f1d7fa88ecfc9c75d42ee1139bc57d214aa74944',
        environment: 'staging', source: '84162427c3a85b60018888938c82c2eb30ca8c5a',
        revision: 'b6f1f57c7e770961ed8c8fc9469837883d23bfea', artifact: 17087961695},
      stale_case: {
        path: 'runs/2026-12-17/50011081549-1/5383/SC-06.json', blob: 'ce227334f56380f07606519f0aaefc0e1201cc35',
        gitops: '42350a0ea8986fbf572d0dff80d1def1ba3cea4d',
      },
      case_record: {
        path: 'runs/2026-12-17/50012304186-1/5383/SC-06.json', blob: '54985f8333a4f7091cd42c582a31922d798faf97',
        run: 50012304186, attempt: 1, issue: 5383, criterion: 'SC-06',
        deployed_source: 'ec1b6335e75537ad950d31fcfc158c24ca33587f',
        gitops: '42d13ac5a62e0837aca256ecfe9f2b1c6958b2cc',
      },
      isolated_files: ['environments/staging-01/shared-rwx/kustomization.yaml',
        'environments/staging-02/shared-rwx/kustomization.yaml'],
      duplicate: {run: 50012977878, attempt: 2, job: 154168713859},
    },
  }),
  issueBinding({
    id: 'lifecycle-negative-and-history-5383',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/deployment-lifecycle-readback.mjs',
    stages: POST, issues: [5383],
    codec: 'lifecycle-controls-and-history', field: 'verified_lifecycle_controls_and_history',
    anchor_sha: 'a36a3651053df474338407b6b40689033dca9f8d',
    observation: {
      controls: {
        pull: 5427, merge: '4b94051ef4beeaa28b9730072fcc31ff8fcf45bd',
        quality: {id: 49957911290, attempt: 1, head: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
          event: 'pull_request', branch: 'fix/5383-deployed-proof', workflow: '.github/workflows/ci-quality.yml'},
        jobs: [
          [153985876848, [['Execute Gate acceptance-case-ingest-selftest', 27],
            ['Execute Gate acceptance-lifecycle-selftest', 36]]],
          [153985876978, [['Execute Gate requirement-acceptance-selftest', 108]]],
        ],
      },
      history: {
        issue: 5379, closed_at: '2026-12-16T07:51:57Z', checkout: '6509f2d53bc3779f15d3a6989920a02cfadfceba',
        closure: {
          repository: 'BestNathan/nession', runId: 49747548963, attempt: 1, jobId: 153250734995,
          workflowPath: '.github/workflows/acceptance-orchestrator.yml',
          event: 'pull_request_target', headSha: 'de5fea99ac4f5e91a7cb722c08a9289ce004d870',
          headBranch: 'feat/5379-sidebar-navigation', jobName: 'reconcile-merged-pr',
          requiredSteps: ['Checkout trusted lifecycle owner', 'Verify deterministic lifecycle policy',
            'Reconcile Issues associated with the merged PR'],
          closure: {issue: 5379, action: 'closed', reason: 'accepted SCs and merged implementation PRs', prs: [5382]},
        },
        run: 49745547375, attempt: 1,
        publication: '06d2786f8f142e1753ae3c83dd6d56edeafcd4c4',
        record: 'runs/2026-12-16/49745547375-1/test/projections/5379.json',
        blob: '034e9eae96b2cf9d275bb1ea5f5f0df6af26396d',
      },
    },
  }),
  issueBinding({
    id: 'deployment-demand-planner-5383',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/deployed-case-readback.mjs',
    stages: PR, issues: [5383],
    codec: 'deployment-demand-controls', field: 'verified_deployment_demand_controls',
    anchor_sha: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
    observation: {
      pull: 5427, merge: '4b94051ef4beeaa28b9730072fcc31ff8fcf45bd',
      quality: {id: 49957911290, attempt: 1, head: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
        event: 'pull_request', branch: 'fix/5383-deployed-proof', workflow: '.github/workflows/ci-quality.yml'},
      jobs: [[153985876963, [['Execute Gate issue-environment-policy-selftest', 92]]]],
      snapshot: {
        source: '84162427c3a85b60018888938c82c2eb30ca8c5a',
        config_digest: 'sha256:4758c154d5fbabb451b0fe00a8b74d3882577046203e281d894eaa2e790bdcd3',
        build: {id: 49989895854, attempt: 1, job: 154096739068,
          head: '84162427c3a85b60018888938c82c2eb30ca8c5a', branch: 'main', event: 'workflow_dispatch',
          workflow: '.github/workflows/release-snapshot.yml'},
        reuse: {id: 49992462499, attempt: 1, job: 154099189074,
          head: 'f1d7fa88ecfc9c75d42ee1139bc57d214aa74944', branch: 'main', event: 'workflow_dispatch',
          workflow: '.github/workflows/release-snapshot.yml'},
        artifact: {id: 17087961695,
          digest: 'sha256:4e8710b0e79318c93b63f41f9adabc5bfb20a7f17e116b63383ccd9fbafe2df9'},
      },
    },
  }),
  issueBinding({
    id: 'deployed-descendant-reuse-5383',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/deployed-case-readback.mjs',
    stages: PR, issues: [5383],
    codec: 'deployed-case-demand-reuse', field: 'verified_deployed_case_demand_reuse',
    anchor_sha: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
    observation: {
      issue: 5383, criterion: 'SC-06',
      implementation: '4b94051ef4beeaa28b9730072fcc31ff8fcf45bd',
      source: 'ec1b6335e75537ad950d31fcfc158c24ca33587f',
      caseTree: '13a4fd42db060b66a3cdd2ef1e6eb6e67694fe8c',
      contract: '9051ee11247eff5bf75f95b2d5a2ed02aa8dd80d5be6d59d15e85ee5f34352bf',
      probe: {id: 50012304186, attempt: 1, job: 154165520254,
        head: 'a36a3651053df474338407b6b40689033dca9f8d', branch: 'main', event: 'workflow_dispatch',
        workflow: '.github/workflows/deploy-identity.yml'},
      deployment: {
        revision: '42d13ac5a62e0837aca256ecfe9f2b1c6958b2cc',
        record: 'runs/2026-12-17/50012304186-1/deployment/staging.json',
        blob: 'e96270392edb433fb97a34aa5b0446b803a856fc',
        execution: 'e65e70b278894cc83d000c5ec476fc393d2e6819657746bfc3437a5dd2422617',
      },
    },
  }),
  issueBinding({
    id: 'deployed-case-rejections-5383',
    family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/deployed-case-readback.mjs',
    stages: PR, issues: [5383],
    codec: 'deployed-case-rejections', field: 'verified_deployed_case_rejections',
    anchor_sha: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
    observation: {
      pull: 5427, merge: '4b94051ef4beeaa28b9730072fcc31ff8fcf45bd',
      quality: {id: 49957911290, attempt: 1, head: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
        event: 'pull_request', branch: 'fix/5383-deployed-proof', workflow: '.github/workflows/ci-quality.yml'},
      jobs: [
        [153985876848, [['Execute Gate acceptance-case-ingest-selftest', 27]]],
        [153985876947, [['Execute Gate deployment-identity-selftest', 19]]],
        [153985876978, [['Execute Gate requirement-acceptance-selftest', 108]]],
      ],
    },
  }),
  issueBinding({
    id: 'deployment-receipt-replay-5383',
    family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/deployed-case-readback.mjs',
    stages: PR, issues: [5383],
    codec: 'deployment-receipt-replay', field: 'verified_deployment_receipt_replay',
    anchor_sha: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
    observation: {
      identity: {id: 49955440957, attempt: 1, job: 153977383313,
        head: '165e4af38877b987964e07f04222021d70e6bb55', branch: 'main',
        event: 'workflow_dispatch', workflow: '.github/workflows/deploy-identity.yml'},
      ingest: {id: 49955672825, attempt: 1, job: 153978245886,
        head: '165e4af38877b987964e07f04222021d70e6bb55', branch: 'main',
        event: 'workflow_run', workflow: '.github/workflows/deploy-identity-ingest.yml'},
      artifact: {id: 17069959895, digest: 'sha256:4973c2d63193e2b295ff8270711152af620b6c6935e74ba053e75bdc8114523f'},
      publication: '6b36a6eff1d7e89fa110c08edbfb27993eb309e2',
      record: 'runs/2026-12-17/49955440957-1/deployment/staging.json',
      blob: '8d7462f0c1215163adac05e9d7b848c903356631',
      environment: 'staging', deployed: '4a1cd4dfc0bebbc124ba468a85d941effb4c5878',
      revision: '844eb45fd489da435303eb944932e3684fa5cda5',
      execution: 'd872f7a631d7b6386aa07611573c8ae3caafb8c437f94ec47b664e78b7712b3a',
    },
  }),
  issueBinding({
    id: 'closure-canaries-5383',
    family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/closure-canary-readback.mjs',
    stages: POST, issues: [5383],
    codec: 'non-deployed-closure-canary', field: 'verified_non_deployed_closure_canary',
    anchor_sha: 'dae3c9824dc38e82e7897fc2a280654acefc1f04',
    observation: {
      issue: 5422, pull: 5423, head: '8f0ce60aa7e888b666bac8fa0efd41d59e42cb6a',
      pending: {
        repository: 'BestNathan/nession', runId: 49953418386, attempt: 1, jobId: 153970666251,
        workflowPath: '.github/workflows/acceptance-orchestrator.yml',
        event: 'pull_request_target', headBranch: 'fix/5383-e2e-closure',
        headSha: '8f0ce60aa7e888b666bac8fa0efd41d59e42cb6a', jobName: 'reconcile-merged-pr',
        requiredSteps: ['Checkout trusted lifecycle owner', 'Verify deterministic lifecycle policy',
          'Reconcile Issues associated with the merged PR'],
        closure: {issue: 5422, action: 'pending',
          reason: 'canonical closure validation: SC-01 is not checked; SC-01 result is Pending; expected Pass or N/A before closure',
          prs: [5423]},
      },
      closed: {
        repository: 'BestNathan/nession', runId: 49953499249, attempt: 1, jobId: 153974017874,
        workflowPath: '.github/workflows/agent-sc-acceptance.yml', event: 'workflow_dispatch',
        headBranch: 'main', headSha: 'dae3c9824dc38e82e7897fc2a280654acefc1f04',
        jobName: 'Deterministic Issue updater',
        requiredSteps: ['Checkout trusted updater', 'Apply Acceptance Report and checkbox projection'],
        closure: {action: 'closed', reason: 'accepted SCs and merged implementation PRs', prs: [5423]},
      },
    },
  }),
  issueBinding({
    id: 'original-pr-recovery-5383',
    family: 'ci.actions', provider: 'ci.actions',
    owner: 'scripts/evidence/closure-canary-readback.mjs',
    stages: POST, issues: [5383],
    codec: 'original-pr-head-recovery', field: 'verified_original_pr_head_recovery',
    anchor_sha: 'dae3c9824dc38e82e7897fc2a280654acefc1f04',
    observation: {
      issue: 5422, pull: 5423, head: '8f0ce60aa7e888b666bac8fa0efd41d59e42cb6a', criterion: 'SC-01',
      contract: 'd3be7997cd30023ecb674271fde1dcbfba605ddf6b11ad2d907e8d28d8a6dd57',
      closed: {runId: 49953499249, attempt: 1, jobId: 153974017874,
        workflowPath: '.github/workflows/agent-sc-acceptance.yml'},
      artifact: {id: 17070808875, digest: 'sha256:9a44d8664b83c49c4854a83d6a030f685a02f69b1a26f631b58f97204bd8d572'},
    },
  }),
  // #5378 SC-05 live AWS EventBridge Scheduler reconcile & 20/20 scheduled
  // delivery readback in ap-southeast-2 (scheduler@f8592525a3, Run 49998895961).
  issueBinding({
    id: 'scheduler-delivery-5378',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/scheduler-delivery.mjs',
    stages: POST,
    issues: [5378],
    codec: 'scheduler-delivery',
    field: 'verified_scheduler_delivery_5378',
    observation: {
      repository: 'BestNathan/nession',
      schedulerBranch: 'scheduler',
      expectedScheduleCount: 20,
      reconcile: {
        runId: 49998895961,
        attempt: 1,
        workflowPath: '.github/workflows/automation-scheduler-reconcile.yml',
        event: 'push',
        headBranch: 'scheduler',
        headSha: 'f8592525a3c5207ca87806c661f06f05cf1de36a',
        artifactName: 'scheduler-reconcile-receipt-49998895961-1',
        region: 'ap-southeast-2',
        requiredJobs: [
          {
            name: 'validate',
            requiredSteps: [
              'Run deterministic scheduler unit tests',
              'Validate scheduler config, cron compilation, and main targets',
            ],
          },
          {
            name: 'reconcile',
            requiredSteps: [
              'Configure AWS credentials (OIDC preferred)',
              'Reconcile full scheduler state and write redacted receipt',
              'Upload redacted reconciliation receipt',
            ],
          },
        ],
      },
      deliveries: [
        { scheduleId: 'metrics-repository', workflow: 'metrics-repository.yml', event: 'repository_dispatch', runId: 49974530219, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'metrics-repository-analytics', workflow: 'metrics-repository-analytics.yml', event: 'repository_dispatch', runId: 49972407424, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'ci-knowledge-ledger-audit', workflow: 'ci-knowledge-ledger-audit.yml', event: 'workflow_dispatch', runId: 49985323882, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'store-governance-audit', workflow: 'store-governance-audit.yml', event: 'workflow_dispatch', runId: 49985375045, attempt: 1, allowedConclusions: ['success', 'failure'], upstreamIssue: 5449 },
        { scheduleId: 'ci-run-store-integrity-audit', workflow: 'ci-run-store-integrity-audit.yml', event: 'repository_dispatch', runId: 49985574933, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'ci-run-store-anchor', workflow: 'ci-run-store-anchor.yml', event: 'repository_dispatch', runId: 49985713135, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'deploy-configure-site', workflow: 'deploy-configure-site.yml', event: 'workflow_dispatch', runId: 49985802206, attempt: 1, allowedConclusions: ['success', 'failure'], upstreamIssue: 5448 },
        { scheduleId: 'deploy-pages', workflow: 'deploy-pages.yml', event: 'workflow_dispatch', runId: 49985988618, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'metrics-agent-hourly', workflow: 'metrics-agent-telemetry.yml', event: 'repository_dispatch', runId: 49990874899, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'metrics-agent-recovery', workflow: 'metrics-agent-telemetry.yml', event: 'repository_dispatch', runId: 49995406209, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'acceptance-agent-reconcile', workflow: 'acceptance-agent-reconcile.yml', event: 'workflow_dispatch', runId: 49995506112, attempt: 1, allowedConclusions: ['success', 'skipped'] },
        { scheduleId: 'acceptance-quota-recovery', workflow: 'acceptance-quota-recovery.yml', event: 'workflow_dispatch', runId: 49995685036, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'store-agent-dispatch-reconcile', workflow: 'store-agent-dispatch-reconcile.yml', event: 'workflow_dispatch', runId: 49995862826, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'deploy-identity-ingest', workflow: 'deploy-identity-ingest.yml', event: 'repository_dispatch', runId: 49995914078, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'acceptance-e2e-failure-bug', workflow: 'acceptance-e2e-failure-bug.yml', event: 'repository_dispatch', runId: 49996134990, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'e2e-staging-lanes', workflow: 'e2e-staging-lanes.yml', event: 'workflow_dispatch', runId: 49998633555, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'e2e-full-admission', workflow: 'e2e-full-regression.yml', event: 'workflow_dispatch', runId: 49997448662, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'deploy-issue-environment', workflow: 'deploy-issue-environment.yml', event: 'workflow_dispatch', runId: 49997491723, attempt: 1, allowedConclusions: ['success'] },
        { scheduleId: 'e2e-failure-replay', workflow: 'e2e-failure-replay.yml', event: 'workflow_dispatch', runId: 49997745044, attempt: 1, allowedConclusions: ['success', 'failure'], upstreamIssue: 5458 },
        { scheduleId: 'acceptance-case-smoke', workflow: 'acceptance-case-smoke.yml', event: 'workflow_dispatch', runId: 49997859715, attempt: 1, allowedConclusions: ['success'] },
      ],
    },
  }),
  // #4482 SC-06 (consolidating #4445/#4012/#3885): read-only re-authentication
  // of the already-committed disposable Qwen V2 canary (#5481 / unmerged PR
  // #5483) and omitted-wake fenced-successor probe (#5444) on trusted main
  // 36784e7427f23eac78c178cec550d3212afdeae5, without re-running the canary.
  issueBinding({
    id: 'agent-v2-lifecycle-readback-4482',
    family: 'store.records',
    provider: 'store.records',
    owner: 'scripts/evidence/v2-lifecycle-readback.mjs',
    stages: POST,
    issues: [4482],
    codec: 'agent-v2-lifecycle-readback',
    field: 'verified_agent_v2_lifecycle_readback',
    observation: {
      repository: 'BestNathan/nession',
      canary: {
        issue: 5481,
        prNumber: 5483,
        threadId: '28f285c073128b5c5cd613496998394d4d659606704f6ed5b87108115c38869d',
        baseSha: '36784e7427f23eac78c178cec550d3212afdeae5',
        headA: 'b3b505c6601db6e79d1888d30825de4df2d3de5f',
        headB: '1e79dc35a2008ad0e7f9f3cffa5786647ffaef5b',
        storeCommit: 'd56cf12e9cb079285d4ca5cd72a8ea8fa26d9e9b',
        versions: { repairDispatch: 15, postRepairReview: 23, waitingMerge: 29 },
        checkpoints: {
          v1Commit: '1ddb1ccca8d45fc487c7ce9f7eccc80917f86500',
          v2Commit: '5320a27ee497efc99399f8f35082cb061a012a36',
        },
      },
      workflowRuns: [
        { label: 'authorized_start', runId: 50067525234, workflowPath: '.github/workflows/acceptance-agent-reconcile.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'developer_implement', runId: 50067859263, workflowPath: '.github/workflows/agent-develop.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'ingest_cp_v1', runId: 50068268553, workflowPath: '.github/workflows/store-agent-development-ingest.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'publisher_head_a', runId: 50068379457, workflowPath: '.github/workflows/store-qwen-publisher.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'review_round_1', runId: 50071010765, workflowPath: '.github/workflows/agent-review.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'review_ingest_1', runId: 50071719420, workflowPath: '.github/workflows/store-agent-review-result-ingest.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'reconcile_unified_feedback', runId: 50072098023, workflowPath: '.github/workflows/acceptance-agent-reconcile.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'developer_repair_resume', runId: 50072227879, workflowPath: '.github/workflows/agent-develop.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'ingest_cp_v2', runId: 50072642428, workflowPath: '.github/workflows/store-agent-development-ingest.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'publisher_head_b', runId: 50072815751, workflowPath: '.github/workflows/store-qwen-publisher.yml', headSha: '36784e7427f23eac78c178cec550d3212afdeae5' },
        { label: 'ci_quality_head_b', runId: 50073012486, workflowPath: '.github/workflows/ci-quality.yml', headSha: '1e79dc35a2008ad0e7f9f3cffa5786647ffaef5b' },
        { label: 'ci_e2e_head_b', runId: 50073012499, workflowPath: '.github/workflows/e2e-tests.yml', headSha: '1e79dc35a2008ad0e7f9f3cffa5786647ffaef5b' },
        { label: 'ci_case_smoke_head_b', runId: 50073012228, workflowPath: '.github/workflows/acceptance-case-smoke.yml', headSha: '1e79dc35a2008ad0e7f9f3cffa5786647ffaef5b' },
        { label: 'reconcile_post_repair', runId: 50073690257, workflowPath: '.github/workflows/acceptance-agent-reconcile.yml', headSha: '75aceb098c362ffe375a2cb23b749b49add562c0' },
        { label: 'review_round_2', runId: 50073907659, workflowPath: '.github/workflows/agent-review.yml', headSha: '75aceb098c362ffe375a2cb23b749b49add562c0' },
        { label: 'review_ingest_2', runId: 50074657144, workflowPath: '.github/workflows/store-agent-review-result-ingest.yml', headSha: '75aceb098c362ffe375a2cb23b749b49add562c0' },
        { label: 'reconcile_acceptance_dispatch', runId: 50074998289, workflowPath: '.github/workflows/acceptance-agent-reconcile.yml', headSha: '75aceb098c362ffe375a2cb23b749b49add562c0' },
        { label: 'independent_acceptance_pr', runId: 50075119055, workflowPath: '.github/workflows/agent-sc-acceptance.yml', headSha: '75aceb098c362ffe375a2cb23b749b49add562c0' },
        { label: 'reconcile_waiting_merge', runId: 50076180151, workflowPath: '.github/workflows/acceptance-agent-reconcile.yml', headSha: '75aceb098c362ffe375a2cb23b749b49add562c0' },
      ],
      jobChecks: [
        { label: 'publisher_head_a_ci_before_review', runId: 50068379457, jobs: [{ name: 'publish', conclusion: 'success' }, { name: 'wake-reviewer', conclusion: 'skipped' }] },
        { label: 'repair_native_checkpoint_restore', runId: 50072227879, jobs: [{ name: 'qwen-restore', conclusion: 'success' }, { name: 'qwen-developer', conclusion: 'success' }] },
        { label: 'publisher_head_b_ci_before_review', runId: 50072815751, jobs: [{ name: 'publish', conclusion: 'success' }, { name: 'wake-reviewer', conclusion: 'skipped' }] },
      ],
      omittedWakeProbe: {
        issue: 5444,
        version: 6,
        storeCommit: '1cadadb64344d53f6ab232aca7902451b582ad56',
      },
    },
  }),
  issueBinding({
    id: 'issue-session-case-readback-5560',
    family: 'case.e2e',
    provider: 'case.e2e',
    owner: 'scripts/evidence/deployed-case-readback.mjs',
    stages: POST,
    issues: [5560],
    codec: 'issue-session-case-readback',
    field: 'verified_issue_session_case_readback',
    observation: {
      issue: 5548,
      criterion: 'SC-04',
      deployed_sha: '93010788f2ce06bbde1e5a07ed2c473626c86c92',
      case_run: 50791696973,
      case_attempt: 1,
      case_head: '3698c037661d7fbb2c25bfe1008de9f316fa23d1',
      ingest_run: 50792095260,
      ingest_attempt: 2,
      ingest_job: 156797420075,
      record_path: 'runs/2026-12-21/50791696973-1/5548/SC-04.json',
      blob_sha: '40a3cf7c02ab71fd0e66b93ea6af437e830dc574',
    },
  }),
  binding({
    id: 'erofs-ghcr-smoke-4084',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/workflow-job.mjs',
    stages: POST,
    issues: [4084],
    codec: 'workflow-job-log',
    field: 'verified_historical_workflow_jobs',
    anchor_sha: 'ca04d0f3e3fc251133091d6de1f7b1d72d43b62a',
    observation: {
      workflowPath: '.github/workflows/deploy-erofs-ghcr-smoke.yml',
      event: 'push',
      jobs: [
        {
          label: 'publish_ghcr',
          runId: 44577510875,
          attempt: 1,
          jobId: 135748903825,
          headSha: 'ca04d0f3e3fc251133091d6de1f7b1d72d43b62a',
          jobName: 'publish-ghcr',
          markers: {
            erofs_bytes: {
              step: 'Build OCI/EROFS, push via native Registry client, and verify GHCR readback',
              text: 'EROFS bytes: 4096',
              value: '4096',
            },
            oci_manifest: {
              step: 'Build OCI/EROFS, push via native Registry client, and verify GHCR readback',
              text: 'OCI Manifest: sha256:ba14629e67aa5e59db3d89b9a7fc615f9ff8f3e6e655df8e9ed6796cb52aea56',
              value: 'ba14629e67aa5e59db3d89b9a7fc615f9ff8f3e6e655df8e9ed6796cb52aea56',
            },
            oci_config: {
              step: 'Build OCI/EROFS, push via native Registry client, and verify GHCR readback',
              text: 'OCI Config: sha256:b5c8c5844250c3b719318f789b537876bfb5cbb36b633abf9a4591b3ca663ad2',
              value: 'b5c8c5844250c3b719318f789b537876bfb5cbb36b633abf9a4591b3ca663ad2',
            },
            erofs_layer: {
              step: 'Build OCI/EROFS, push via native Registry client, and verify GHCR readback',
              text: 'EROFS Layer: sha256:26552ba950b84b4e575dc73c91d617eb97abb34a642fecff721688d746782134',
              value: '26552ba950b84b4e575dc73c91d617eb97abb34a642fecff721688d746782134',
            },
            ghcr_readback: {
              step: 'Build OCI/EROFS, push via native Registry client, and verify GHCR readback',
              text: 'GHCR readback PASS: ghcr.io/bestnathan/nession-erofs-smoke:ci-44577510875-1@sha256:ba14629e67aa5e59db3d89b9a7fc615f9ff8f3e6e655df8e9ed6796cb52aea56',
              value: 'ci-44577510875-1',
            },
            push_objects: {
              step: 'Build OCI/EROFS, push via native Registry client, and verify GHCR readback',
              text: 'push objects: uploaded=2 reused=0 manifests=1',
            },
          },
        },
      ],
    },
  }),
  binding({
    id: 'base-runtime-release-4245',
    family: 'ci.actions',
    provider: 'ci.actions',
    owner: 'scripts/evidence/workflow-job.mjs',
    stages: POST,
    issues: [4245],
    codec: 'workflow-job-log',
    field: 'verified_historical_workflow_jobs',
    anchor_sha: '8c998f0b7f34e1824d557473fcf137bf7d6bf7ca',
    observation: {
      workflowPath: '.github/workflows/release-bases.yml',
      event: 'workflow_run',
      jobs: [
        {
          label: 'dev_publish',
          runId: 50956128574,
          attempt: 1,
          jobId: 157308608397,
          headSha: '8c998f0b7f34e1824d557473fcf137bf7d6bf7ca',
          jobName: 'release (ubuntu, 24.04, dev) / publish',
          markers: {
            index_built: {
              step: 'Flatten OCI layouts to standalone EROFS and publish complete Index to GHCR',
              text: 'Complete Base OCI Index ghcr.io/bestnathan/nession-base:ubuntu-24.04-dev@sha256:60250206511b105bf2601ef5d1f0fe163f17d59f177d788edac8aced339b434c platforms={"linux/amd64", "linux/arm64"}',
              value: '60250206511b105bf2601ef5d1f0fe163f17d59f177d788edac8aced339b434c',
            },
            publish_counts: {
              step: 'Flatten OCI layouts to standalone EROFS and publish complete Index to GHCR',
              text: 'GHCR Base publish: previous=None new=sha256:60250206511b105bf2601ef5d1f0fe163f17d59f177d788edac8aced339b434c uploaded=4 reused=0 manifests=3',
              value: '60250206511b105bf2601ef5d1f0fe163f17d59f177d788edac8aced339b434c',
            },
          },
        },
        {
          label: 'dev_readback',
          runId: 50956128574,
          attempt: 1,
          jobId: 157310187854,
          headSha: '8c998f0b7f34e1824d557473fcf137bf7d6bf7ca',
          jobName: 'release (ubuntu, 24.04, dev) / readback',
          markers: {
            amd64_readback: {
              step: 'Independently read back complete Base Index/Manifest/Config/EROFS graph by digest',
              text: 'Readback verified linux/amd64: manifest=sha256:28560942062ba091c8aa42fb171c48f0f4a20f9e99fde7b31d45cf93984c0624 config=sha256:9257b141ee8df5683e820f158c81e8ce7909bc74579ed72607580c1b200843c9 erofs=sha256:577bf87097c73d227f6e52f33774ff4f8b61499574c70a088542baf3425ca7e1 (439947264 bytes)',
              value: '577bf87097c73d227f6e52f33774ff4f8b61499574c70a088542baf3425ca7e1',
            },
            arm64_readback: {
              step: 'Independently read back complete Base Index/Manifest/Config/EROFS graph by digest',
              text: 'Readback verified linux/arm64: manifest=sha256:5ed3ce4d53139f29d301448584292525a448c158be41f3c59c57f8f99122a8a2 config=sha256:297897290ca5529f8d0b4991fd81becdc65413a5c15440da448f20dc2c3bdab4 erofs=sha256:0b7689dadcfe398759203d6aac62a0148df211baa32efbfa8080fc4ad956a160 (452829184 bytes)',
              value: '0b7689dadcfe398759203d6aac62a0148df211baa32efbfa8080fc4ad956a160',
            },
            index_readback_pass: {
              step: 'Independently read back complete Base Index/Manifest/Config/EROFS graph by digest',
              text: 'Independent Base OCI Index/Manifest/Config/EROFS readback PASS: ghcr.io/bestnathan/nession-base:ubuntu-24.04-dev@sha256:60250206511b105bf2601ef5d1f0fe163f17d59f177d788edac8aced339b434c',
              value: 'ubuntu-24.04-dev',
            },
          },
        },
        {
          label: 'dev_verify_amd64',
          runId: 50956128574,
          attempt: 1,
          jobId: 157311219997,
          headSha: '8c998f0b7f34e1824d557473fcf137bf7d6bf7ca',
          jobName: 'release (ubuntu, 24.04, dev) / verify (linux, amd64, linux-amd64)',
          markers: {
            ubuntu_os: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: 'NAME="Ubuntu"',
            },
            dpkg_version: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: "Debian 'dpkg' package management program version 1.22.6 (amd64).",
              value: '1.22.6',
            },
            apt_version: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: 'apt 2.8.4 (amd64)',
              value: '2.8.4',
            },
            gcc_version: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: 'gcc (Ubuntu 13.3.0-6ubuntu2~24.04.2) 13.3.0',
              value: '13.3.0',
            },
          },
        },
        {
          label: 'dev_verify_arm64',
          runId: 50956128574,
          attempt: 1,
          jobId: 157311219911,
          headSha: '8c998f0b7f34e1824d557473fcf137bf7d6bf7ca',
          jobName: 'release (ubuntu, 24.04, dev) / verify (linux, arm64, linux-arm64)',
          markers: {
            ubuntu_os: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: 'NAME="Ubuntu"',
            },
            dpkg_version: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: "Debian 'dpkg' package management program version 1.22.6 (arm64).",
              value: '1.22.6',
            },
            apt_version: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: 'apt 2.8.4 (arm64)',
              value: '2.8.4',
            },
            gcc_version: {
              step: 'Verify extracted Base rootfs on native target architecture with no GHCR credentials',
              text: 'gcc (Ubuntu 13.3.0-6ubuntu2~24.04.2) 13.3.0',
              value: '13.3.0',
            },
          },
        },
      ],
    },
  }),
]);

export function bindingsFor(family, query) {
  const issue = Number.isSafeInteger(query.issue_number) ? query.issue_number : null;
  return SOURCE_BINDINGS.filter((item) => {
    if (item.family !== family) return false;
    if (!item.stages.includes(query.stage)) return false;
    if (item.issues && !(issue !== null && item.issues.includes(issue))) return false;
    if (item.anchor_sha && item.anchor_sha !== query.target_sha.toLowerCase()) return false;
    return true;
  });
}

export function bindingInventory() {
  return SOURCE_BINDINGS.map((item) => ({
    id: item.id,
    provider: item.provider,
    stages: [...item.stages],
    issues: item.issues ? [...item.issues] : [],
    codec: item.codec,
    field: item.field,
    owner: item.owner,
    anchor_sha: item.anchor_sha ?? null,
  }));
}

export function bindingFamilyCounts() {
  const counts = {};
  for (const item of SOURCE_BINDINGS) {
    counts[item.family] = (counts[item.family] ?? 0) + 1;
  }
  return counts;
}
