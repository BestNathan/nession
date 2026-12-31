import { ProjectsPlugin } from './ProjectsPlugin';

/** Module singleton bound by `useAppConnection` and every fixture route. */
export const projectsApi = new ProjectsPlugin();
export { ProjectSelect } from './components/ProjectSelect';
export type { ProjectSelectProps } from './components/ProjectSelect';
export { resolveProjectLabel } from './model/projectLabel';
export type {
  Project,
  ProjectDraft,
  ProjectLocation,
  ProjectSessionDefaults,
  ProjectShellProps,
  ProjectSource,
} from './types';
