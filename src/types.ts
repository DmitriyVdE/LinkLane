export interface AppEntry {
  name: string;
  hotkey: string | null;
  is_installed: boolean;
  is_hidden: boolean;
  icon: string | null;
}

export interface Settings {
  apps: AppEntry[];
  picker_height: number;
  is_setup: boolean;
}

export interface InstalledApp {
  name: string;
  /** The browser profile this entry opens links in (see `apps.ts`), and its name. */
  profile: string | null;
  profile_name: string | null;
  hotkey: string | null;
  icon: string | null;
  is_hidden: boolean;
}

/** A browser with more than one profile, for the Apps tab. */
export interface BrowserProfiles {
  app_name: string;
  profiles: { id: string; name: string; shown: boolean }[];
}
