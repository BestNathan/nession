import { useState } from 'react';

type Section = 'projects' | 'agents';

function readSection(key: string, section: Section) {
  try {
    return localStorage.getItem(`${key}:${section}`) === 'open';
  } catch {
    return false;
  }
}

export function useSidebarSections(serverScope: string) {
  const key = `nession:sidebar:${serverScope}`;
  const [preferences, setPreferences] = useState(() => ({
    key, projects: readSection(key, 'projects'), agents: readSection(key, 'agents'),
  }));
  const current = preferences.key === key ? preferences : {
    key, projects: readSection(key, 'projects'), agents: readSection(key, 'agents'),
  };

  function toggle(section: Section) {
    const open = !current[section];
    setPreferences({ ...current, [section]: open });
    try {
      localStorage.setItem(`${key}:${section}`, open ? 'open' : 'closed');
    } catch {
      // The section remains operable when browser storage is unavailable.
    }
  }

  return { projects: current.projects, agents: current.agents, toggle };
}
