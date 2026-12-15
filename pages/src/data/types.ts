// Public snapshot contracts consumed by the Pages UI. These mirror the
// validated public projections; the producer scripts remain the schema owner.
export interface Freshness {
  state: string;
  age_hours?: number | null;
}

export interface SourceInfo {
  repository?: string;
  main_sha?: string | null;
  metrics_sha?: string | null;
  acceptance_results_sha?: string | null;
  generated_at?: string;
}

export interface RepositoryCurrent {
  loc?: number | null;
  files?: number | null;
  tests?: number | null;
  rust_coverage?: number | null;
  web_coverage?: number | null;
  protocol_units?: number | null;
  unit_pass?: number | null;
}

export interface RepositoryEfficiency {
  commits_7d?: number | null;
  additions_7d?: number | null;
  deletions_7d?: number | null;
  merged_7d?: number | null;
  open_issues?: number | null;
  open_prs?: number | null;
}

export interface AnalyticsLineCounts {
  physical: number;
  code: number;
  comment_only: number;
  blank: number;
  unknown: number;
  inline_comment: number;
}

export interface AnalyticsGroup extends AnalyticsLineCounts { name: string; }

export interface AnalyticsCrossGroup extends AnalyticsLineCounts {
  language:string; purpose:string; module:string; origin:string; content_kind:string;
}
export interface AnalyticsDetail {
  inventory: {regular_files:number; blob_bytes:number; directories:number; text:number; binary:number; unknown:number; symlink:number; gitlink:number; lfs_pointer:number};
  extensions: {name:string;entries:number;text_files:number;physical:number;blank:number}[];
  stock_delta:number|null;
  semantic: {
    authored_sloc:number; parsed_sloc:number; generated_physical:number; vendor_physical:number;
    code_additions:number; code_deletions:number; reclassified_lines:number;
    diagnostics:{parser_unavailable:number;parse_error:number;unclassified_lines:number};
    cross:AnalyticsCrossGroup[];
    file_groups: {language:string;purpose:string;module:string;origin:string;content_kind:string;text_files:number}[];
  }|null;
}

export interface AnalyticsDay {
  detail?: AnalyticsDetail;
  date: string;
  status: 'partial' | 'unavailable' | 'not_applicable';
  commit: string | null;
  physical: number | null;
  files: number | null;
  blank: number | null;
  additions: number | null;
  deletions: number | null;
  churn: number | null;
  semantic: {total: AnalyticsLineCounts; language: AnalyticsGroup[]; purpose: AnalyticsGroup[]; module: AnalyticsGroup[]} | null;
}

export interface RepositoryAnalytics {
  schema_version: 1;
  status: 'partial' | 'unavailable';
  metrics_sha: string | null;
  series: 'semantic-history-preview-v2' | 'inventory-history-preview-v1' | null;
  days: AnalyticsDay[];
}

export interface RepositoryAnalyticsIndex {
  schema_version:1;
  summary:RepositoryAnalytics;
  months:{month:string;sha256:string;bytes:number;count:number}[];
}

export interface RepositoryHealthMetric {
  status: 'fresh' | 'stale' | 'unavailable';
  sha: string | null;
  measured_at: string | null;
  run_id: number | null;
  outcome: 'success' | 'failure' | null;
  value: number | null;
  pass_rate: number | null;
  skipped?: number | null;
  availability_reason?: string;
  applicability?: 'current' | 'unchanged' | 'changed' | 'unknown' | 'unavailable';
  applicability_reason?: string;
  age_hours?: number | null;
  overdue?: boolean | null;
  latest_outcome: string | null;
  latest_run_id: number | null;
}
export interface RepositoryObservedGroup {
  status: 'complete' | 'partial' | 'unavailable';
  measured_domains: number;
  expected_domains: number;
  mixed_revision: boolean;
  total: number | null;
  known_subtotal: number | null;
  passed: number | null;
  failed: number | null;
  skipped: number | null;
  pass_rate: number | null;
  oldest_measured_at: string | null;
  newest_measured_at: string | null;
}
export interface RepositoryObservedTests {
  unit: RepositoryObservedGroup;
  integration: RepositoryObservedGroup;
  e2e: RepositoryObservedGroup;
  all: RepositoryObservedGroup;
}
export interface RepositorySection {
  health?: Record<string, RepositoryHealthMetric>;
  observed?: RepositoryObservedTests;
  analytics?: RepositoryAnalytics;
  analytics_index?:RepositoryAnalyticsIndex;
  available?: boolean;
  sha?: string | null;
  generated_at?: string | null;
  freshness?: Freshness;
  current?: RepositoryCurrent;
  efficiency?: RepositoryEfficiency;
}

export interface AgentSummary {
  runs_7d?: number | null;
  runs_30d?: number | null;
  tokens_7d?: number | null;
  tokens_observed_runs?: number | null;
  duration_7d?: number | null;
  duration_avg_7d?: number | null;
  duration_observed_runs?: number | null;
  tools_7d?: number | null;
  tools_observed_runs?: number | null;
  cost_7d?: number | null;
  cost_observed_runs?: number | null;
}

export interface DistributionItem {
  name: string;
  count: number;
}

export interface DistributionPanel {
  available?: boolean;
  items?: DistributionItem[];
}

export interface AgentRosterItem {
  id: string;
  role: string;
  provider?: string;
  observed_7d?: number | null;
}

export interface AgentRun {
  run_id: number;
  attempt: number;
  workflow: string;
  github_workflow?: string;
  issue?: number | null;
  outcome: string;
  provider: string;
  observed_at: string;
  duration_ms: number;
  url: string;
}

export interface AgentOutcomeItem {
  id: string;
  role: string;
  provider?: string;
  total: number;
  success: number;
  failure: number;
  cancelled: number;
  timed_out: number;
  unknown: number;
  recent?: AgentRun[];
}

export interface AgentOutcomeWindow {
  status?: string;
  unattributed?: number | null;
  truncated?: boolean;
  items?: AgentOutcomeItem[];
}

export interface AgentsSection {
  available?: boolean;
  generated_at?: string | null;
  freshness?: Freshness;
  summary?: AgentSummary;
  roster?: AgentRosterItem[];
  outcomes?: Partial<Record<'7d' | '30d', AgentOutcomeWindow>>;
  distribution?: Partial<
    Record<
      '7d' | '30d',
      {providers?: DistributionPanel; workflows?: DistributionPanel}
    >
  >;
}

export interface PullReference {
  number: number;
  url: string;
}

export interface IssueReferences {
  status?: string;
  prs?: PullReference[];
}

export interface IssueRun {
  run_id: number;
  attempt: number;
  workflow: string;
  github_workflow?: string;
  target_sha?: string | null;
  agent_id?: string | null;
  role?: string | null;
  provider?: string | null;
  tokens_total?: number | null;
  duration_ms?: number | null;
  observed_at?: string;
  verification?: string;
  pr_linkage?: string;
  url: string;
}

export interface PublicIssue {
  number: number;
  title: string;
  state: string;
  url: string;
  updated_at: string;
  observed_agent_runs_7d?: number | null;
  pr_references?: IssueReferences;
  agent_runs?: IssueRun[];
}

export interface WorkflowRunEvidence {
  run_id: number;
  attempt: number;
  status: string;
  url: string;
}

export interface PullWorkflow {
  head_sha?: string | null;
  ci?: WorkflowRunEvidence | null;
  e2e?: WorkflowRunEvidence | null;
}

export interface ReviewEvent {
  review_id: number;
  commit_sha: string;
  state: string;
  submitted_at?: string;
  url: string;
}

export interface PullReview {
  status?: string;
  latest?: ReviewEvent | null;
}

export interface PublicPull {
  number: number;
  title: string;
  state: string;
  url: string;
  updated_at: string;
  workflow?: PullWorkflow;
  review?: PullReview;
}

export interface LineageEdge {
  issue: number;
  pr_number: number;
  pr_head_sha: string;
  role: string;
  agent_id: string;
  run_id: number;
  attempt: number;
  source_url: string;
  source_ref_sha: string;
  slice_id?: number | null;
  verification?: string;
}

export interface Lineage {
  status?: string;
  source_ref_sha?: string;
  truncated?: boolean;
  edges?: LineageEdge[];
}

export interface AgentResultRecord {
  issue: number;
  role: string;
  agent_id: string;
  run_id: number;
  attempt: number;
  source_url: string;
}

export interface AgentResultObservations {
  status?: string;
  truncated?: boolean;
  records?: AgentResultRecord[];
}

export interface AcceptanceRecord {
  issue?: number;
  id: string;
  result: string;
  run_id: number;
  attempt: number;
  target_sha: string;
  url: string;
}

export interface AcceptanceE2E {
  status?: string;
  source_sha?: string | null;
  records?: AcceptanceRecord[];
}

export interface AgentStoreReadiness {
  status?: string;
  sha?: string | null;
  url?: string | null;
}

export interface WorkSection {
  issues_status?: string;
  pulls_status?: string;
  workflow_runs_status?: string;
  issues?: PublicIssue[];
  pulls?: PublicPull[];
  agent_run_source?: string;
  lineage?: Lineage;
  agent_result_observations?: AgentResultObservations;
  acceptance_e2e?: AcceptanceE2E;
  agent_store_readiness?: AgentStoreReadiness;
}

export interface EvidenceStore {
  name: string;
  purpose: string;
  state: string;
  sha: string;
  url: string;
  updated_at?: string | null;
  freshness?: Freshness;
  records?: number | null;
  truncated?: boolean;
}

export interface EvidenceSection {
  stores?: EvidenceStore[];
}

export interface SiteSnapshot {
  schema_version?: number;
  generated_at?: string;
  source?: SourceInfo;
  repository?: RepositorySection;
  agents?: AgentsSection;
  work?: WorkSection;
  evidence?: EvidenceSection;
}
