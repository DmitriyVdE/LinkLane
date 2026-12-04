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
  linked: DeviceView[];
  /** Found on the network, not linked yet. */
  nearby: DeviceView[];
}
