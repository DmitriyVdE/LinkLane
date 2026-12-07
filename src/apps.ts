import type { InstalledApp } from "./types";

/** One entry in the apps list: a browser, or one of its profiles. */
export function appKey(app: Pick<InstalledApp, "name" | "profile">): string {
  return app.profile === null ? app.name : `${app.name}\u0000${app.profile}`;
}

/** What to call an entry in the picker: a profile entry by the profile's name. */
export function appLabel(app: InstalledApp): string {
  return app.profile_name ?? app.name;
}
