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

/** Another computer running LinkLane. */
export interface DeviceView {
  id: string;
  name: string;
  online: boolean;
}

export interface DevicesView {
  /** This device. */
  id: string;
  name: string;
  /** Port chosen in Preferences (or the default). */
  port: number;
  /** Port actually listened on; differs when the chosen one was taken. */
  listening_port: number | null;
  /** Why this device doesn't listen, if it doesn't. */
  listen_problem: string | null;
  /** Other computers may ask to link (on for 2 minutes). */
  allow_linking: boolean;
  /** "Allow linking" turned off after 3 failed tries. */
  linking_locked: boolean;
  linked: DeviceView[];
  /** Found on the network, not linked yet. */
  nearby: DeviceView[];
  /** Ports forwarded for links to localhost, both ways. */
  forwards: ForwardView[];
}

export interface ForwardView {
  /** For `stop_forward`. */
  key: string;
  port: number;
  /** The other device's name. */
  device: string;
  /** True: localhost:port here goes to `device`. False: `device` uses this computer's port. */
  listening: boolean;
  kind: "callback" | "dev_server";
}

/** A browser with more than one profile, for the Apps tab. */
export interface BrowserProfiles {
  app_name: string;
  profiles: { id: string; name: string; shown: boolean }[];
}
