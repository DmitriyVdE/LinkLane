import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Eye, EyeOff, LoaderCircle } from "lucide-react";
import { useApps } from "../../hooks/useApps";
import {
  DndContext,
  closestCenter,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core";
import {
  arrayMove,
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import type { BrowserProfiles, InstalledApp } from "../../types";
import { appKey } from "../../apps";
import { useTauriEvent } from "../../hooks/useTauriEvent";

function normalizeHotkey(value: string): string | null {
  const trimmed = value.trim();
  if (!trimmed) return null;

  const char = trimmed[0];
  if (!/^[a-z0-9]$/i.test(char)) return null;

  return char.toLowerCase();
}

function SortableAppItem({
  app,
  index,
  onSetHotkey,
  onSetHidden,
  isSavingHidden,
}: {
  app: InstalledApp;
  index: number;
  onSetHotkey: (key: string, hotkey: string | null) => void;
  onSetHidden: (app: InstalledApp, isHidden: boolean) => void;
  isSavingHidden: boolean;
}) {
  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: appKey(app) });

  const style = {
    transform: CSS.Transform.toString(transform),
    transition,
    opacity: isDragging ? 0.5 : 1,
  };

  return (
    <div
      ref={setNodeRef}
      style={style}
      className="flex items-center rounded-xl bg-gray-50 p-3 shadow-sm dark:bg-gray-800"
    >
      <span
        {...attributes}
        {...listeners}
        className="mr-2 cursor-grab text-gray-400 active:cursor-grabbing"
        title="Drag to reorder"
      >
        ⠿
      </span>
      <span className="w-8 text-center text-sm text-gray-400">
        {index + 1}
      </span>
      <span className="flex items-center gap-3">
        {app.icon ? (
          <img src={app.icon} alt="" className="size-7" />
        ) : (
          <span className="flex size-7 items-center justify-center rounded-md bg-gray-200 text-xs dark:bg-gray-700">
            {app.name[0]}
          </span>
        )}
        <span className={`text-sm ${app.is_hidden ? "opacity-60" : ""}`}>
          {app.name}
          {app.profile_name && <span className="text-gray-500 dark:text-gray-400"> · {app.profile_name}</span>}
        </span>
        {app.is_hidden && (
          <span className="rounded bg-gray-200 px-1.5 py-0.5 text-[10px] uppercase tracking-wide text-gray-600 dark:bg-gray-700 dark:text-gray-300">
            Hidden
          </span>
        )}
      </span>
      <label className="ml-auto flex items-center gap-2 text-xs text-gray-500 dark:text-gray-400">
        <span>Hotkey</span>
        <input
          type="text"
          inputMode="text"
          maxLength={1}
          value={app.hotkey ?? ""}
          onChange={(event) => {
            const rawValue = event.target.value;
            if (!rawValue) {
              onSetHotkey(appKey(app), null);
              return;
            }

            const normalized = normalizeHotkey(rawValue);
            if (normalized) {
              onSetHotkey(appKey(app), normalized);
            }
          }}
          className="h-7 w-9 rounded-md border border-gray-300 bg-white text-center text-xs font-medium uppercase text-gray-700 outline-none ring-blue-500 transition focus:ring-2 dark:border-gray-600 dark:bg-gray-700 dark:text-gray-200"
          aria-label={`Hotkey for ${app.profile_name ?? app.name}`}
          title="Single letter or number"
        />
      </label>
      <button
        type="button"
        onClick={() => onSetHidden(app, !app.is_hidden)}
        disabled={isSavingHidden}
        className="ml-2 inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-xs text-gray-600 transition hover:bg-gray-100 disabled:cursor-not-allowed disabled:opacity-60 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-700"
        title={app.is_hidden ? "Show in picker" : "Hide from picker"}
      >
        {isSavingHidden ? (
          <LoaderCircle className="size-3 animate-spin" aria-hidden="true" />
        ) : app.is_hidden ? (
          <Eye className="size-3" aria-hidden="true" />
        ) : (
          <EyeOff className="size-3" aria-hidden="true" />
        )}
        {isSavingHidden ? "Saving..." : app.is_hidden ? "Show" : "Hide"}
      </button>
    </div>
  );
}

export default function AppsTab() {
  const { apps: initialApps, loading } = useApps();
  const [apps, setApps] = useState<InstalledApp[]>([]);
  const [savedHotkeys, setSavedHotkeys] = useState<Record<string, string | null>>({});
  const [isSavingHotkeys, setIsSavingHotkeys] = useState(false);
  const [savingHiddenApps, setSavingHiddenApps] = useState<Record<string, boolean>>({});

  useEffect(() => {
    if (!loading) {
      setApps(initialApps);
      setSavedHotkeys(
        Object.fromEntries(
          initialApps.map((app) => [appKey(app), app.hotkey ?? null])
        )
      );
    }
  }, [initialApps, loading]);

  const sensors = useSensors(
    useSensor(PointerSensor),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    })
  );

  const handleDragEnd = async (event: DragEndEvent) => {
    const { active, over } = event;
    if (!over || active.id === over.id) return;

    const oldIndex = apps.findIndex((a) => appKey(a) === active.id);
    const newIndex = apps.findIndex((a) => appKey(a) === over.id);
    const reordered = arrayMove(apps, oldIndex, newIndex);
    setApps(reordered);

    await invoke("reorder_apps", {
      ordered: reordered.map((a) => ({ name: a.name, profile: a.profile })),
    });
  };

  const handleSetHotkey = (key: string, hotkey: string | null) => {
    setApps((prev) =>
      prev.map((item) => {
        if (appKey(item) === key) {
          return { ...item, hotkey };
        }

        if (hotkey && item.hotkey?.toLowerCase() === hotkey.toLowerCase()) {
          return { ...item, hotkey: null };
        }

        return item;
      })
    );
  };

  const handleSetHidden = (app: InstalledApp, isHidden: boolean) => {
    const key = appKey(app);
    const previousHidden =
      apps.find((item) => appKey(item) === key)?.is_hidden ?? false;

    setSavingHiddenApps((prev) => ({ ...prev, [key]: true }));
    setApps((prev) =>
      prev.map((item) =>
        appKey(item) === key ? { ...item, is_hidden: isHidden } : item
      )
    );

    setTimeout(() => {
      invoke("set_app_hidden", {
        appName: app.name,
        profile: app.profile,
        isHidden,
      })
        .catch((error) => {
          console.error("Failed to update hidden state:", error);
          setApps((prev) =>
            prev.map((item) =>
              appKey(item) === key
                ? { ...item, is_hidden: previousHidden }
                : item
            )
          );
        })
        .finally(() => {
          setSavingHiddenApps((prev) => {
            const next = { ...prev };
            delete next[key];
            return next;
          });
        });
    }, 100);
  };

  const changedHotkeyApps = apps.filter(
    (app) => (savedHotkeys[appKey(app)] ?? null) !== (app.hotkey ?? null)
  );
  const hasPendingHotkeyChanges = changedHotkeyApps.length > 0;

  const handleSaveHotkeys = () => {
    if (!hasPendingHotkeyChanges || isSavingHotkeys) return;

    setIsSavingHotkeys(true);

    setTimeout(() => {
      invoke("set_app_hotkeys", {
        updates: changedHotkeyApps.map((app) => ({
          appName: app.name,
          profile: app.profile,
          hotkey: app.hotkey,
        })),
      })
        .then(() => {
          setSavedHotkeys(
            Object.fromEntries(
              apps.map((app) => [appKey(app), app.hotkey ?? null])
            )
          );
        })
        .catch((error) => {
          console.error("Failed to set hotkey:", error);
        })
        .finally(() => {
          setIsSavingHotkeys(false);
        });
    }, 100); // Slight delay to ensure UI updates before potential main thread work
  };

  // Only the first load: a reload (a profile ticked) keeps the tab as it is,
  // with open sections and the scroll position.
  if (loading && apps.length === 0) {
    return (
      <div className="flex items-center justify-center py-12">
        <div className="size-6 animate-spin rounded-full border-2 border-blue-500 border-t-transparent" />
      </div>
    );
  }

  return (
    <div>
      <DndContext
        sensors={sensors}
        collisionDetection={closestCenter}
        onDragEnd={handleDragEnd}
      >
        <SortableContext
          items={apps.map(appKey)}
          strategy={verticalListSortingStrategy}
        >
          <div className="space-y-2">
            {apps.map((app, index) => (
              <SortableAppItem
                key={appKey(app)}
                app={app}
                index={index}
                onSetHotkey={handleSetHotkey}
                onSetHidden={handleSetHidden}
                isSavingHidden={savingHiddenApps[appKey(app)] ?? false}
              />
            ))}
          </div>
        </SortableContext>
      </DndContext>
      {apps.length > 0 && (
        <div className="mt-3 space-y-2 text-xs text-gray-500 dark:text-gray-400">
          <p>Drag and drop to reorder browsers.</p>
          <p>Assign one letter or number to launch directly from the picker.</p>
          <p>Use Hide to remove a browser from the picker list.</p>
          <div className="flex items-center justify-between pt-1">
            <span>
              {hasPendingHotkeyChanges
                ? `${changedHotkeyApps.length} unsaved hotkey change${changedHotkeyApps.length === 1 ? "" : "s"}`
                : "All hotkeys saved"}
            </span>
            <button
              type="button"
              onClick={handleSaveHotkeys}
              disabled={!hasPendingHotkeyChanges || isSavingHotkeys}
              className="inline-flex items-center gap-1.5 rounded-md bg-blue-500 px-2.5 py-1 text-white transition hover:bg-blue-600 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {isSavingHotkeys && (
                <LoaderCircle className="size-3 animate-spin" aria-hidden="true" />
              )}
              {isSavingHotkeys ? "Saving..." : "Save Hotkeys"}
            </button>
          </div>
        </div>
      )}
      <BrowserProfilesSection />
    </div>
  );
}

/** Browsers with several profiles: a ticked profile gets its own entry above. */
function BrowserProfilesSection() {
  const [browsers, setBrowsers] = useState<BrowserProfiles[]>([]);
  const [filters, setFilters] = useState<Record<string, string>>({});

  const load = useCallback(() => {
    invoke<BrowserProfiles[]>("get_browser_profiles")
      .then(setBrowsers)
      .catch((error) => console.error("Failed to read browser profiles:", error));
  }, []);
  useEffect(load, [load]);
  useTauriEvent("apps-updated", load);

  if (browsers.length === 0) return null;

  return (
    <div className="mt-6">
      <p className="text-sm font-medium">Browser profiles</p>
      <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
        Tick a profile to give it its own entry, so links open right in that profile. A profile always opens in
        front, also when you ask for the background.
      </p>
      {browsers.map((browser) => {
        const filter = (filters[browser.app_name] ?? "").toLowerCase();
        const ticked = browser.profiles.filter((p) => p.shown).length;
        return (
          <details key={browser.app_name} className="mt-2 rounded-xl bg-gray-50 p-3 dark:bg-gray-800">
            <summary className="cursor-pointer text-sm">
              {browser.app_name}{" "}
              <span className="text-xs text-gray-500 dark:text-gray-400">
                {browser.profiles.length} profiles{ticked > 0 ? `, ${ticked} listed` : ""}
              </span>
            </summary>
            {browser.profiles.length > 8 && (
              <input
                value={filters[browser.app_name] ?? ""}
                onChange={(e) => setFilters((prev) => ({ ...prev, [browser.app_name]: e.target.value }))}
                placeholder="Filter"
                aria-label={`Filter ${browser.app_name} profiles`}
                className="mt-2 w-full rounded-md border border-gray-300 bg-white px-2 py-1 text-sm dark:border-gray-600 dark:bg-gray-900"
              />
            )}
            <ul className="mt-2 max-h-60 space-y-1 overflow-y-auto">
              {browser.profiles
                .filter((p) => p.name.toLowerCase().includes(filter))
                .map((profile) => (
                  <li key={profile.id}>
                    <label className="flex items-center gap-2 text-sm">
                      <input
                        type="checkbox"
                        checked={profile.shown}
                        onChange={() =>
                          invoke("set_profile_shown", {
                            appName: browser.app_name,
                            profile: profile.id,
                            shown: !profile.shown,
                          }).catch((error) => console.error("Failed to change the profile:", error))
                        }
                      />
                      <span className="truncate">{profile.name}</span>
                    </label>
                  </li>
                ))}
            </ul>
          </details>
        );
      })}
    </div>
  );
}
