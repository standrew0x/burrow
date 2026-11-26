import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { MouseEvent } from "react";
import type Hls from "hls.js";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
import { openPath, openUrl } from "@tauri-apps/plugin-opener";

import {
  addLinks,
  addToBoard,
  createBoard,
  createVirtualClip,
  captureVideoFrame,
  captureRenderedVideoFrame,
  deleteAssets,
  deleteBoard,
  downloadAssets,
  importPaths,
  relinkLocalAsset,
  openLocalSource,
  isPlayableInline,
  libraryRoot,
  listAssets,
  listBoardAssets,
  listBoards,
  listDismissed,
  moveToBoard,
  undismiss,
  playbackUrl,
  blobUrl,
  removeFromBoard,
  renameBoard,
  renderVideoClip,
  searchAssets,
  setNote,
  syncFromX,
  thumbUrl,
  clearXSession,
  saveXSession,
  xFolders,
  xDownloadsFolder,
  xStatus,
  xVideoQualities,
  openboardStatus, openboardBoards, pairOpenboard, disconnectOpenboard, sendToOpenboard,
} from "./api";
import type { OpenboardStatus, OpenboardBoard } from "./api";
import type {
  Asset,
  Board,
  Dismissed,
  DownloadReport,
  FailedImport,
  SyncKinds,
  XStatus,
  XVideoQuality,
} from "./types";
import burrowMark from "../src-tauri/icons/128x128.png";
import { DialogHeader, Icon, Modal, Popover } from "./ui";
import "./App.css";

interface Notice {
  imported: number;
  duplicates: number;
  failed: FailedImport[];
  deleted?: number;
  bytesFreed?: number;
  /** Present when the notice came from an X sync rather than a drop. */
  syncedFrom?: string;
  images?: number;
  videos?: number;
  /** Present when the notice came from downloading linked references. */
  downloaded?: number;
  bytesWritten?: number;
  deduplicated?: number;
  /** Skipped because they were deleted from the library before. */
  dismissed?: number;
  /**
   * Why a sync stopped, and whether asking for more would return more.
   *
   * A count on its own cannot tell those two apart, and reading "38 imported"
   * as "that is all there was" when it was really "that is all you asked for"
   * is exactly what makes a working sync feel like it is losing things.
   */
  stoppedBecause?: string;
  moreAvailable?: boolean;
  scanned?: string;
  /** Present when a video frame was saved into the library. */
  captured?: string;
  /** Present when a virtual or rendered video clip was created. */
  clipped?: string;
}

/** Anything that looks like a link the app could resolve. */
const URL_PATTERN = /^https?:\/\/\S+$/i;

/**
 * Pulls URLs out of pasted text.
 *
 * Split on whitespace rather than taking the whole string: copying a link out
 * of a page routinely drags along surrounding text, and pasting several at once
 * is the fastest way to add a batch.
 */
function urlsIn(text: string): string[] {
  return text
    .split(/\s+/)
    .map((s) => s.replace(/[),.]+$/, "").trim())
    .filter((s) => URL_PATTERN.test(s));
}

function sourceLabel(value: string | null): string | null {
  if (!value) return null;
  try {
    const host = new URL(value).hostname.replace(/^www\./, "");
    if (["youtube.com", "m.youtube.com", "music.youtube.com", "youtu.be"].includes(host)) {
      return "YouTube";
    }
    if (host === "open.spotify.com" || host === "spotify.link") return "Spotify";
    if (host === "music.apple.com") return "Apple Music";
    if (host === "instagram.com" || host === "m.instagram.com") return "Instagram";
    if (host === "vimeo.com" || host === "player.vimeo.com") return "Vimeo";
    if (["x.com", "twitter.com", "mobile.x.com", "mobile.twitter.com"].includes(host)) {
      return "X";
    }
    return "Source";
  } catch {
    return null;
  }
}

function isMusicSource(value: string | null): boolean {
  const label = sourceLabel(value);
  return label === "YouTube" || label === "Spotify" || label === "Apple Music";
}

function adaptiveVimeo(asset: Asset | null): boolean {
  if (!asset || asset.state !== "linked" || sourceLabel(asset.sourceUrl) !== "Vimeo") return false;
  if (asset.adaptiveStream) return true;
  try { return new URL(asset.remoteUrl ?? "").pathname.endsWith(".m3u8"); } catch { return false; }
}

/** Batch sizes offered next to the Sync button.
 *
 *  These are presets, not the limit — the box beside them takes any number, and
 *  0 means everything. A fixed menu is what made a large bookmark collection
 *  feel permanently truncated: measured against the real account, the timeline
 *  holds ~1500 media items, so a menu topping out at 100 could never reach most
 *  of it.
 *
 *  Cost differs enormously by mode. Linking fetches one poster per item and is
 *  quick; downloading measured ~26s per video end to end, so a few hundred
 *  videos is hours. That is why link-only is the default. */
const SYNC_BATCH_OPTIONS = [10, 25, 50, 100, 250, 500] as const;
const DEFAULT_SYNC_BATCH = 25;
/** Matches MAX_SYNC_LIMIT in commands.rs; keep the two in step. */
const MAX_SYNC_BATCH = 5000;
/** Load the full supported library so a client-side sort is not just sorting
 *  the newest page and quietly omitting older saves. */
const VIEW_LIMIT = MAX_SYNC_BATCH;

/**
 * Recording-only mode. It never reads or writes X credentials and is inert in
 * normal builds. Local paths supplied by the demo launcher are still imported
 * through Burrow's real ingestion pipeline so the resulting library is honest.
 */
const DEMO_MODE = import.meta.env.VITE_BURROW_DEMO === "1";
const DEMO_X_PATHS = (import.meta.env.VITE_BURROW_DEMO_X_PATHS ?? "")
  .split(/[|;]/)
  .map((path: string) => path.trim())
  .filter(Boolean);
const DEMO_IMPORT_PATHS = (import.meta.env.VITE_BURROW_DEMO_IMPORT_PATHS ?? "")
  // PowerShell treats semicolons naturally in environment values; accept both
  // separators so the demo picker remains portable across launch methods.
  .split(/[|;]/)
  .map((path: string) => path.trim())
  .filter(Boolean);

/** OkLab search radius. See DEFAULT_COLOR_TOLERANCE in commands.rs for how
 *  this number was picked; keep the two in step. */
const COLOR_TOLERANCE = 0.05;

function normalizedColorQuery(value: string | null): string | null {
  if (!value) return null;
  const digits = value.trim().replace(/^#/, "");
  if (!/^(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(digits)) return null;
  return `#${digits.toLowerCase()}`;
}

async function renderedFramePng(video: HTMLVideoElement): Promise<number[]> {
  if (video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA || !video.videoWidth || !video.videoHeight) {
    throw new Error("The video frame is not ready yet. Press play, then try again.");
  }
  const canvas = document.createElement("canvas");
  canvas.width = video.videoWidth;
  canvas.height = video.videoHeight;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Burrow could not create a snapshot canvas.");
  context.drawImage(video, 0, 0, canvas.width, canvas.height);
  const blob = await new Promise<Blob>((resolve, reject) => {
    try {
      canvas.toBlob(
        (value) => (value ? resolve(value) : reject(new Error("The video frame could not be encoded."))),
        "image/png",
      );
    } catch {
      reject(new Error("The video source did not allow its frame to be captured."));
    }
  });
  return Array.from(new Uint8Array(await blob.arrayBuffer()));
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

function formatDuration(ms: number): string {
  const total = Math.round(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

function formatFrameTime(ms: number): string {
  const safe = Math.max(0, Math.round(ms));
  const totalSeconds = Math.floor(safe / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  const millis = safe % 1000;
  return `${minutes}:${String(seconds).padStart(2, "0")}.${String(millis).padStart(3, "0")}`;
}

type SortKey = "added" | "name" | "posted" | "xSaved" | "kind" | "size" | "duration";
type SortDirection = "asc" | "desc";
type SourceFilter = "all" | "local" | "x" | "links";
type Theme = "light" | "dark";
type ViewLayout = "grid" | "list";
type BoardDialog = { kind: "create"; assetIds: number[] } | { kind: "rename"; board: Board };
type Confirmation = {
  title: string;
  detail: string;
  extra?: string;
  action: string;
  danger?: boolean;
  run: () => Promise<void>;
};

const SORT_OPTIONS: { key: SortKey; label: string }[] = [
  { key: "added", label: "Date added to Burrow" },
  { key: "name", label: "Name" },
  { key: "posted", label: "Date posted on X" },
  { key: "xSaved", label: "Saved order on X" },
  { key: "kind", label: "Media type" },
  { key: "size", label: "File size" },
  { key: "duration", label: "Video duration" },
];

const NAME_COLLATOR = new Intl.Collator(undefined, {
  numeric: true,
  sensitivity: "base",
});

const SOURCE_DATE = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" });
const IMPORT_DATE = new Intl.DateTimeFormat(undefined, {
  month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit",
});

/** Compare decimal strings without losing precision in JavaScript numbers. */
function compareDecimalStrings(a: string, b: string): number {
  if (!/^\d+$/.test(a) || !/^\d+$/.test(b)) return NAME_COLLATOR.compare(a, b);
  const left = a.replace(/^0+/, "") || "0";
  const right = b.replace(/^0+/, "") || "0";
  return left.length === right.length
    ? left.localeCompare(right)
    : left.length - right.length;
}

function defaultDirection(key: SortKey): SortDirection {
  return key === "name" || key === "kind" ? "asc" : "desc";
}

function directionLabel(key: SortKey, direction: SortDirection): string {
  if (key === "name" || key === "kind") return direction === "asc" ? "A–Z" : "Z–A";
  if (key === "size") return direction === "asc" ? "Smallest first" : "Largest first";
  if (key === "duration") return direction === "asc" ? "Shortest first" : "Longest first";
  if (key === "xSaved") return direction === "asc" ? "Earlier saves first" : "Recent saves first";
  if (key === "posted") return direction === "asc" ? "Oldest posts first" : "Newest posts first";
  return direction === "asc" ? "Oldest added first" : "Newest added first";
}

function formatSourceDate(value: string): string {
  // Legacy rows contain YYYY-MM-DD; newer X syncs preserve the exact time.
  // Noon keeps the legacy form from shifting back a day in western timezones.
  const date = new Date(value.includes("T") ? value : `${value}T12:00:00`);
  return Number.isNaN(date.getTime())
    ? value
    : (value.includes("T") ? IMPORT_DATE : SOURCE_DATE).format(date);
}

function formatImportedDate(value: number): string {
  // v9 stores microseconds. Accept older second/millisecond values as well so
  // an open view stays readable while its database migration completes.
  const milliseconds =
    value >= 100_000_000_000_000
      ? value / 1000
      : value >= 100_000_000_000
        ? value
        : value * 1000;
  const date = new Date(milliseconds);
  return Number.isNaN(date.getTime())
    ? "Unknown"
    : IMPORT_DATE.format(date);
}

function sourceGroup(asset: Asset): Exclude<SourceFilter, "all"> {
  if (!asset.sourceUrl && !asset.remoteUrl) return "local";
  return sourceLabel(asset.sourceUrl) === "X" ? "x" : "links";
}

function originalPathLabel(value: string) {
  const prefix = "\\\\?\\";
  if (value.startsWith(prefix + "UNC\\")) return "\\\\" + value.slice(8);
  return value.startsWith(prefix) ? value.slice(4) : value;
}

type GalleryProps = {
  assets: Asset[];
  selected: Set<number>;
  downloading: Set<number>;
  layout: ViewLayout;
  sortKey: SortKey;
  onOpen: (event: MouseEvent, asset: Asset) => void;
  onSelect: (event: MouseEvent, id: number) => void;
  onNote: (asset: Asset) => void;
  onDownload: (ids: number[]) => void;
  onColour: (hex: string) => void;
};

// Playback time and dialog keystrokes change often. Keep the reference sheet
// out of those renders, even when hundreds of cards are visible in the library.
const LibraryGallery = memo(function LibraryGallery({ assets, selected, downloading, layout, sortKey, onOpen, onSelect, onNote, onDownload, onColour }: GalleryProps) {
  return (
    <section className={`grid${layout === "list" ? " grid--list" : ""}`} aria-label="References">
      {assets.map((asset, index) => {
        const name = asset.originalName ?? asset.hash.slice(0, 12);
        const source = sourceLabel(asset.sourceUrl);
        const isVideo = asset.kind === "video";
        const isLinked = asset.state === "linked";
        const isClip = asset.clipSourceAssetId !== null;
        const artwork = isMusicSource(asset.sourceUrl);
        const checked = selected.has(asset.id);
        const date = sortKey === "posted" && asset.postedAt ? `Posted ${formatSourceDate(asset.postedAt)}`
          : sortKey === "xSaved" && asset.xBookmarkSortIndex ? `X save #${index + 1}`
          : sortKey === "added" ? `Added ${formatImportedDate(asset.importedAt)}` : null;
        return (
          <figure className={`tile${checked ? " tile--selected" : ""}`} key={asset.id}>
            <div className="tile__visual">
              <div className="tile__media">
                <button className="tile__preview" type="button" onClick={(event) => onOpen(event, asset)}
                  title={`${isVideo ? "Play" : "View"} ${name}`} aria-label={`${isVideo ? "Play" : "View"} ${name}`}>
                  <img src={thumbUrl(asset)} alt="" loading="lazy" decoding="async" draggable={false} />
                  {isVideo && <span className="tile__duration"><Icon name="play" size={13} />
                    {asset.durationMs !== null ? formatDuration(asset.durationMs) : "Video"}</span>}
                </button>
                <button type="button" className="tile__select" aria-pressed={checked}
                  aria-label={`${checked ? "Deselect" : "Select"} ${name}`} title={checked ? "Deselect" : "Select (Shift-click for a range)"}
                  onClick={(event) => onSelect(event, asset.id)}>
                  {checked && <Icon name="check" size={15} />}
                </button>
                {isClip && <span className="tile__clipBadge"><Icon name="scissors" size={12} /> Clip</span>}
              </div>
              {asset.swatches.length > 0 && <div className="palette" role="group" aria-label="Reference colours">
                {asset.swatches.map((swatch, i) => (
                  <button type="button" key={i} className="palette__swatch" style={{ background: swatch.hex, flexGrow: swatch.weight }}
                    title={`Find similar colours: ${swatch.hex}`} aria-label={`Find references with colour ${swatch.hex}`}
                    onClick={() => onColour(swatch.hex)} />
                ))}
              </div>}
            </div>
            <figcaption className="tile__meta">
              <div className="tile__text">
                <button type="button" className="tile__name" title={name} onClick={(event) => onOpen(event, asset)}>{name}</button>
                <div className="tile__details">
                  <span>{asset.width && asset.height ? `${asset.width} × ${asset.height}` : isVideo ? "Video" : "Image"}</span>
                  {asset.localPath ? (
                    <span className={asset.sourceAvailable ? "" : "tile__unavailable"} title={asset.localPath}>
                      {asset.sourceAvailable ? "On drive" : "File unavailable"}
                    </span>
                  ) : isLinked ? (
                    <span className="tile__linked"><Icon name="cloud" size={13} />{isClip ? "Virtual clip" : "Linked"}</span>
                  ) : <span>{formatBytes(asset.bytes)}</span>}
                  {source && asset.sourceUrl && (
                    <button className="tile__source" type="button" title={`Open source on ${source}`}
                      onClick={() => void openUrl(asset.sourceUrl!)}>{source}<Icon name="external" size={12} /></button>
                  )}
                </div>
                {asset.note && <button className="tile__noteText" type="button" title={asset.note} onClick={() => onNote(asset)}>{asset.note}</button>}
              </div>
              {date && <span className="tile__date" title={date}>{date}</span>}
              <div className="tile__actions">
                {isLinked && !isClip && (
                  <button type="button" className="iconButton" disabled={downloading.size > 0}
                    title={artwork ? "Save cover artwork" : "Download for offline use"}
                    aria-label={`${artwork ? "Save artwork for" : "Download"} ${name}`} onClick={() => onDownload([asset.id])}>
                    {downloading.has(asset.id) ? <span className="spinner" /> : <Icon name="download" size={16} />}
                  </button>
                )}
                <button type="button" className={`iconButton${asset.note ? " tile__note--has" : ""}`}
                  aria-label={asset.note ? `Edit note for ${name}` : `Add a note to ${name}`}
                  title={asset.note ? "Edit note" : "Add note"} onClick={() => onNote(asset)}>
                  <Icon name="note" size={16} />
                </button>
              </div>
            </figcaption>
          </figure>
        );
      })}
    </section>
  );
});

export default function App() {
  const [assets, setAssets] = useState<Asset[]>([]);
  const [boards, setBoards] = useState<Board[]>([]);
  const [loading, setLoading] = useState(true);
  const [dragging, setDragging] = useState(false);
  const [importingCount, setImportingCount] = useState<number | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [root, setRoot] = useState("");
  const [viewing, setViewing] = useState<Asset | null>(null);
  const [locatingFile, setLocatingFile] = useState(false);
  const [viewerFullscreen, setViewerFullscreen] = useState(false);
  const viewerFrame = useRef<HTMLDivElement | null>(null);
  const viewerVideo = useRef<HTMLVideoElement | null>(null);
  const [capturingFrame, setCapturingFrame] = useState(false);
  const [playbackFailed, setPlaybackFailed] = useState(false);
  const [videoQualities, setVideoQualities] = useState<XVideoQuality[]>([]);
  const [videoQualityUrl, setVideoQualityUrl] = useState<string | null>(null);
  const [qualitiesLoading, setQualitiesLoading] = useState(false);
  const [qualityError, setQualityError] = useState<string | null>(null);
  const vimeoPlayer = useRef<Hls | null>(null);
  const [vimeoLevels, setVimeoLevels] = useState<{ index: number; label: string }[]>([]);
  const [vimeoLevel, setVimeoLevel] = useState(-1);
  const [clipOpen, setClipOpen] = useState(false);
  const [clipStartMs, setClipStartMs] = useState(0);
  const [clipEndMs, setClipEndMs] = useState(0);
  const [clipName, setClipName] = useState("");
  const [clipPrecise, setClipPrecise] = useState(true);
  const [clipPreviewing, setClipPreviewing] = useState(false);
  const [creatingClip, setCreatingClip] = useState(false);
  const [viewerDurationMs, setViewerDurationMs] = useState(0);
  const [viewerPositionMs, setViewerPositionMs] = useState(0);
  const frameDurationSeconds = useRef(1 / 30);
  const lastVideoFrame = useRef<{ mediaTime: number; presentedFrames: number } | null>(null);
  const videoFrameCallback = useRef<number | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [syncBatch, setSyncBatch] = useState<number>(DEFAULT_SYNC_BATCH);
  const [syncOpen, setSyncOpen] = useState(false);
  const [syncKinds, setSyncKinds] = useState<SyncKinds>("all");
  /** "" means every bookmark, not a folder. */
  const [syncFolder, setSyncFolder] = useState("");
  const [syncFrom, setSyncFrom] = useState("");
  const [syncTo, setSyncTo] = useState("");
  const [folders, setFolders] = useState<string[]>([]);
  const [foldersLoading, setFoldersLoading] = useState(false);
  const [foldersError, setFoldersError] = useState<string | null>(null);
  const [connectOpen, setConnectOpen] = useState(false);
  const [xState, setXState] = useState<XStatus | null>(null);
  const [xChecking, setXChecking] = useState(false);
  const [authTokenInput, setAuthTokenInput] = useState("");
  const [ct0Input, setCt0Input] = useState("");
  const [connectError, setConnectError] = useState<string | null>(null);
  const [syncError, setSyncError] = useState<string | null>(null);
  const [linkOpen, setLinkOpen] = useState(false);
  const [linkError, setLinkError] = useState<string | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [openboardTargets, setOpenboardTargets] = useState<number[] | null>(null);
  const [openboardConnection, setOpenboardConnection] = useState<OpenboardStatus | null>(null);
  const [openboardList, setOpenboardList] = useState<OpenboardBoard[]>([]);
  const [openboardChoice, setOpenboardChoice] = useState("");
  const [openboardCode, setOpenboardCode] = useState("");
  const [openboardPort, setOpenboardPort] = useState(47831);
  const [openboardCopy, setOpenboardCopy] = useState(false);
  const [openboardBusy, setOpenboardBusy] = useState(false);
  const [openboardError, setOpenboardError] = useState<string | null>(null);
  const [openboardMessage, setOpenboardMessage] = useState<string | null>(null);
  const [boardDialog, setBoardDialog] = useState<BoardDialog | null>(null);
  const [boardName, setBoardName] = useState("");
  const [boardBusy, setBoardBusy] = useState(false);
  const [boardError, setBoardError] = useState<string | null>(null);
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const [viewerMessage, setViewerMessage] = useState<string | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const assetRequest = useRef(0);
  const addingLinkRequest = useRef(false);

  /** null = the whole library. */
  const [activeBoardId, setActiveBoardId] = useState<number | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [linkInput, setLinkInput] = useState("");
  /** Reference whose note is open for editing, and the draft text. */
  const [editingNote, setEditingNote] = useState<Asset | null>(null);
  const [noteDraft, setNoteDraft] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [searchFilter, setSearchFilter] = useState<string | null>(null);
  const [addingLinks, setAddingLinks] = useState(false);
  const [syncDownload, setSyncDownload] = useState(false);
  /** Viewing the tombstone list rather than any set of references. */
  const [showDismissed, setShowDismissed] = useState(false);
  const [dismissed, setDismissed] = useState<Dismissed[]>([]);
  /** Ids currently being fetched, so their tiles can show it. */
  const [downloading, setDownloading] = useState<Set<number>>(new Set());
  const [sortKey, setSortKey] = useState<SortKey>("added");
  const [sortDirection, setSortDirection] = useState<SortDirection>("desc");
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");
  const [theme, setTheme] = useState<Theme>(() =>
    window.localStorage.getItem("burrow-theme") === "dark" ? "dark" : "light",
  );
  const [viewLayout, setViewLayout] = useState<ViewLayout>(() =>
    window.localStorage.getItem("burrow-library-layout") === "list" ? "list" : "grid",
  );
  const selectionAnchor = useRef<number | null>(null);

  const activeBoard = useMemo(
    () => boards.find((b) => b.id === activeBoardId) ?? null,
    [boards, activeBoardId],
  );

  const sortedAssets = useMemo(() => {
    const value = (asset: Asset): string | number | null => {
      switch (sortKey) {
        case "name":
          return asset.originalName ?? asset.hash;
        case "posted":
          return asset.postedAt;
        case "xSaved":
          return asset.xBookmarkSortIndex;
        case "kind":
          return `${asset.kind} ${asset.state}`;
        case "size":
          return asset.bytes;
        case "duration":
          return asset.durationMs;
        case "added":
        default:
          return asset.importedAt;
      }
    };

    const visible =
      sourceFilter === "all"
        ? assets
        : assets.filter((asset) => sourceGroup(asset) === sourceFilter);

    return [...visible].sort((left, right) => {
      const a = value(left);
      const b = value(right);
      // Unknown source dates/order and image durations always go last. Flipping
      // direction should not make rows with no value look newest or largest.
      if (a === null && b !== null) return 1;
      if (a !== null && b === null) return -1;
      if (a === null && b === null)
        return sortDirection === "asc" ? left.id - right.id : right.id - left.id;

      let compared: number;
      if (sortKey === "xSaved") {
        compared = compareDecimalStrings(String(a), String(b));
      } else if (typeof a === "number" && typeof b === "number") {
        compared = a - b;
      } else {
        compared = NAME_COLLATOR.compare(String(a), String(b));
      }
      if (compared === 0) {
        // IDs reflect insertion order and make same-batch timestamps stable.
        // Filename was the old fallback, which made date sorts look random.
        compared = left.id - right.id;
      }
      return sortDirection === "asc" ? compared : -compared;
    });
  }, [assets, sortDirection, sortKey, sourceFilter]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    window.localStorage.setItem("burrow-theme", theme);
  }, [theme]);

  useEffect(() => {
    window.localStorage.setItem("burrow-library-layout", viewLayout);
  }, [viewLayout]);

  const clearSelection = useCallback(() => {
    selectionAnchor.current = null;
    setSelected(new Set());
  }, []);

  const applySearch = useCallback((query: string) => {
    const next = query.trim() || null;
    if (next === searchFilter) return;
    setLoading(true);
    setSearchFilter(next);
    clearSelection();
  }, [clearSelection, searchFilter]);

  useEffect(() => {
    if (showDismissed || (searchQuery.trim() || null) === searchFilter) return;
    const timer = window.setTimeout(() => applySearch(searchQuery), 220);
    return () => window.clearTimeout(timer);
  }, [applySearch, searchFilter, searchQuery, showDismissed]);

  useEffect(() => {
    if (viewing || linkOpen || connectOpen || syncOpen || boardDialog || confirmation || shortcutsOpen || editingNote || openboardTargets) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k" && !showDismissed) {
        event.preventDefault();
        searchInput.current?.focus();
        searchInput.current?.select();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [viewing, linkOpen, connectOpen, syncOpen, boardDialog, confirmation, shortcutsOpen, editingNote, showDismissed, openboardTargets]);

  useEffect(() => {
    const onFullscreenChange = () =>
      setViewerFullscreen(document.fullscreenElement === viewerFrame.current);
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => document.removeEventListener("fullscreenchange", onFullscreenChange);
  }, []);

  useEffect(() => {
    setVideoQualities([]);
    setVideoQualityUrl(null);
    setQualityError(null);
    if (
      !viewing ||
      viewing.kind !== "video" ||
      viewing.state !== "linked" ||
      sourceLabel(viewing.sourceUrl) !== "X"
    ) {
      setQualitiesLoading(false);
      return;
    }

    let cancelled = false;
    setQualitiesLoading(true);
    xVideoQualities(viewing.id)
      .then((qualities) => {
        if (cancelled) return;
        setVideoQualities(qualities);
        const initial =
          qualities.find(
            (quality) => quality.url === (viewing.clipQualityUrl ?? viewing.remoteUrl),
          ) ?? qualities[0];
        setVideoQualityUrl(initial?.url ?? null);
      })
      .catch(() => {
        if (!cancelled) {
          setQualityError("Quality options are unavailable for this post.");
        }
      })
      .finally(() => {
        if (!cancelled) setQualitiesLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [viewing]);

  useEffect(() => {
    setVimeoLevels([]);
    setVimeoLevel(-1);
    const video = viewerVideo.current;
    if (!adaptiveVimeo(viewing) || !video || !viewing) return;
    const url = playbackUrl(viewing);
    if (!url) return;
    let cancelled = false;
    let active: Hls | null = null;
    void import("hls.js").then(({ default: Hls }) => {
      if (cancelled) return;
      if (!Hls.isSupported()) {
        if (video.canPlayType("application/vnd.apple.mpegurl")) video.src = url;
        else setPlaybackFailed(true);
        return;
      }
      const hls = new Hls({ enableWorker: false, maxBufferLength: 20, maxMaxBufferLength: 40,
        backBufferLength: 15, capLevelToPlayerSize: true });
      active = hls;
      vimeoPlayer.current = hls;
      hls.on(Hls.Events.MANIFEST_PARSED, () => {
        setVimeoLevels(hls.levels.map((level, index) => ({ index, label: `${level.height}p` })));
        const cap = hls.levels.reduce((last, level, index) => level.height <= 720 ? index : last, -1);
        if (cap >= 0) hls.autoLevelCapping = cap;
        void video.play().catch(() => {});
      });
      hls.on(Hls.Events.ERROR, (_event, data) => {
        if (data.fatal) setPlaybackFailed(true);
      });
      hls.loadSource(url);
      hls.attachMedia(video);
    }).catch(() => { if (!cancelled) setPlaybackFailed(true); });
    return () => { cancelled = true; active?.destroy(); vimeoPlayer.current = null; };
  }, [viewing]);

  useEffect(() => {
    setViewerMessage(null);
    setClipOpen(false);
    setClipName("");
    setCreatingClip(false);
    setClipPreviewing(false);
    setViewerPositionMs(viewing?.clipStartMs ?? 0);
    setViewerDurationMs(viewing?.durationMs ?? 0);
    setClipStartMs(viewing?.clipStartMs ?? 0);
    setClipEndMs(viewing?.clipEndMs ?? viewing?.durationMs ?? 0);
    frameDurationSeconds.current = 1 / 30;
    lastVideoFrame.current = null;
  }, [viewing?.id]);

  const watchVideoFrames = useCallback((video: HTMLVideoElement) => {
    if (!("requestVideoFrameCallback" in video)) return;
    if (videoFrameCallback.current !== null) {
      video.cancelVideoFrameCallback(videoFrameCallback.current);
    }
    const sample = (_now: number, metadata: VideoFrameCallbackMetadata) => {
      const previous = lastVideoFrame.current;
      if (previous) {
        const frames = metadata.presentedFrames - previous.presentedFrames;
        const elapsed = metadata.mediaTime - previous.mediaTime;
        if (frames > 0 && elapsed > 0) {
          const perFrame = elapsed / frames;
          if (perFrame >= 1 / 240 && perFrame <= 1 / 10) {
            frameDurationSeconds.current = perFrame;
          }
        }
      }
      lastVideoFrame.current = {
        mediaTime: metadata.mediaTime,
        presentedFrames: metadata.presentedFrames,
      };
      videoFrameCallback.current = video.requestVideoFrameCallback(sample);
    };
    videoFrameCallback.current = video.requestVideoFrameCallback(sample);
  }, []);

  useEffect(() => {
    const video = viewerVideo.current;
    return () => {
      if (video && videoFrameCallback.current !== null) {
        video.cancelVideoFrameCallback(videoFrameCallback.current);
      }
    };
  }, [viewing?.id]);

  const refreshBoards = useCallback(async () => {
    try {
      setBoards(await listBoards());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const refresh = useCallback(async () => {
    const request = ++assetRequest.current;
    try {
      let next: Asset[];
      if (activeBoardId !== null) {
        if (searchFilter) {
          const [items, matches] = await Promise.all([
            listBoardAssets(activeBoardId, VIEW_LIMIT, 0),
            searchAssets(searchFilter, COLOR_TOLERANCE, VIEW_LIMIT),
          ]);
          const ids = new Set(matches.map((asset) => asset.id));
          next = items.filter((asset) => ids.has(asset.id));
        } else {
          next = await listBoardAssets(activeBoardId, VIEW_LIMIT, 0);
        }
      } else if (searchFilter) {
        next = await searchAssets(searchFilter, COLOR_TOLERANCE, VIEW_LIMIT);
      } else {
        next = await listAssets(VIEW_LIMIT, 0);
      }
      if (request === assetRequest.current) setAssets(next);
    } catch (e) {
      if (request === assetRequest.current) setError(String(e));
    } finally {
      if (request === assetRequest.current) setLoading(false);
    }
  }, [activeBoardId, searchFilter]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    void refreshBoards();
    libraryRoot()
      .then(setRoot)
      .catch(() => {});
    if (DEMO_MODE) {
      setXState({
        connected: false,
        hasSession: false,
        detail: "Demo account ready to connect",
      });
      return;
    }
    // One authenticated call at startup so the Sync button can say whether it
    // will actually work before the user presses it.
    setXChecking(true);
    xStatus()
      .then(setXState)
      .catch(() => {})
      .finally(() => setXChecking(false));
  }, [refreshBoards]);

  const connectX = async () => {
    setXChecking(true);
    setConnectError(null);
    try {
      if (DEMO_MODE) {
        await new Promise((resolve) => window.setTimeout(resolve, 900));
        setXState({
          connected: true,
          hasSession: true,
          detail: "@a16z-demo · mock connection",
        });
        setConnectOpen(false);
        return;
      }
      const status = await saveXSession(authTokenInput, ct0Input);
      setXState(status);
      if (status.connected) {
        // Only clear the fields on success; keeping them on failure lets the
        // user fix one value rather than re-paste both.
        setAuthTokenInput("");
        setCt0Input("");
        setConnectOpen(false);
      }
    } catch (e) {
      setConnectError(String(e));
    } finally {
      setXChecking(false);
    }
  };

  const disconnectX = async () => {
    try {
      if (DEMO_MODE) {
        setXState({
          connected: false,
          hasSession: false,
          detail: "Demo account ready to connect",
        });
        setFolders([]);
        return;
      }
      setXState(await clearXSession());
      setFolders([]);
    } catch (e) {
      setConnectError(String(e));
    }
  };

  const returnToLibrary = useCallback(() => {
    setShowDismissed(false);
    setActiveBoardId(null);
    setSearchFilter(null);
    setSearchQuery("");
    setSourceFilter("all");
    clearSelection();
    window.scrollTo(0, 0);
  }, [clearSelection]);

  const runImport = useCallback(
    async (paths: string[]) => {
      if (paths.length === 0) return;
      setImportingCount(paths.length);
      setNotice(null);
      setError(null);
      try {
        const report = await importPaths(paths);
        setNotice({
          imported: report.imported.length,
          duplicates: report.duplicates,
          failed: report.failed,
        });
        // A drop always lands in the library, so show it there rather than
        // leaving the user staring at an unchanged board.
        returnToLibrary();
        await refresh();
        await refreshBoards();
      } catch (e) {
        setError(String(e));
      } finally {
        setImportingCount(null);
      }
    },
    [refresh, refreshBoards, returnToLibrary],
  );

  const locateOriginal = async (asset: Asset) => {
    if (locatingFile) return;
    setLocatingFile(true);
    try {
      const chosen = await openFileDialog({
        title: "Locate original file",
        multiple: false,
        directory: false,
        filters: [{ name: "Original media", extensions: [asset.ext] }],
      });
      if (!chosen || Array.isArray(chosen)) return;
      const updated = await relinkLocalAsset(asset.id, chosen);
      setAssets((previous) => previous.map((item) => item.id === updated.id ? updated : item));
      setViewing((current) => current?.id === updated.id ? updated : current);
      setPlaybackFailed(false);
      setError(null);
    } catch (error) {
      setError(String(error));
    } finally {
      setLocatingFile(false);
    }
  };

  // Tauri's native drag-drop, not React's onDrop. With dragDropEnabled (the
  // default) Tauri intercepts the OS drop and HTML5 drag events never fire, so
  // a React onDrop handler would silently do nothing.
  //
  // This delivers *file paths*, which covers drops from Explorer. Dragging an
  // image straight out of a browser hands over CF_HTML or FileContents rather
  // than a path and is not covered here -- that needs a native IDropTarget.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === "over") {
          setDragging(true);
        } else if (event.payload.type === "drop") {
          setDragging(false);
          void runImport(event.payload.paths);
        } else {
          setDragging(false);
        }
      })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => setError(String(e)));

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [runImport]);

  const runAddLinks = useCallback(
    async (urls: string[]) => {
      if (urls.length === 0 || addingLinkRequest.current) return;
      addingLinkRequest.current = true;
      setAddingLinks(true);
      setError(null);
      setLinkError(null);
      setNotice(null);
      try {
        const report = await addLinks(urls);
        returnToLibrary();
        setNotice({
          imported: report.imported.length,
          duplicates: report.duplicates,
          // Without this, pasting a link you deleted earlier reports a bare
          // "0 imported" and looks broken, which is the whole failure mode
          // tombstones were supposed to avoid rather than create.
          dismissed: report.dismissed,
          failed: report.failed,
        });
        setLinkInput("");
        setLinkOpen(false);
        await refresh();
        await refreshBoards();
      } catch (e) {
        setError(String(e));
        setLinkError(String(e));
      } finally {
        addingLinkRequest.current = false;
        setAddingLinks(false);
      }
    },
    [refresh, refreshBoards, returnToLibrary],
  );

  // Paste is the primary way links get in. Dragging a link cannot be caught:
  // Tauri's dragDropEnabled (which the file drop above depends on) makes
  // WebView2 hand OS drops to Rust as file paths and suppresses the DOM drop
  // event, and a dragged URL carries no paths — so it arrives as an empty list
  // with nothing to read. Turning that off to catch URL drags would break file
  // drops, which is the worse trade.
  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      if (viewing || linkOpen || connectOpen || syncOpen || boardDialog || confirmation || shortcutsOpen || editingNote || openboardTargets) return;
      const target = e.target as HTMLElement | null;
      // Never steal a paste aimed at a field — the cookie inputs and the link
      // box itself are all typed into.
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      const urls = urlsIn(e.clipboardData?.getData("text") ?? "");
      if (urls.length === 0) return;
      e.preventDefault();
      void runAddLinks(urls);
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [runAddLinks, viewing, linkOpen, connectOpen, syncOpen, boardDialog, confirmation, shortcutsOpen, editingNote, openboardTargets]);

  const runDownload = useCallback(
    async (ids: number[]): Promise<DownloadReport | null> => {
      if (ids.length === 0) return null;
      setDownloading(new Set(ids));
      setError(null);
      setNotice(null);
      try {
        const report = await downloadAssets(ids);
        setNotice({
          imported: 0,
          duplicates: 0,
          failed: report.failed,
          downloaded: report.downloaded.length,
          bytesWritten: report.bytesWritten,
          deduplicated: report.deduplicated,
        });
        await refresh();
        await refreshBoards();
        return report;
      } catch (e) {
        setError(String(e));
        return null;
      } finally {
        setDownloading(new Set());
      }
    },
    [refresh, refreshBoards],
  );

  const pickMedia = useCallback(async () => {
    if (DEMO_MODE) {
      await runImport(DEMO_IMPORT_PATHS);
      return;
    }
    try {
      const selected = await openFileDialog({
        multiple: true,
        directory: false,
        filters: [
          {
            name: "Images and video",
            extensions: [
                  "png",
                  "jpg",
                  "jpeg",
                  "webp",
                  "gif",
                  "avif",
                  "bmp",
                  "tif",
                  "tiff",
                  "mp4",
                  "m4v",
                  "mov",
                  "webm",
                  "mkv",
                ],
          },
        ],
      });
      if (!selected) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      await runImport(paths);
    } catch (e) {
      setError(String(e));
    }
  }, [runImport]);

  const downloadAndPlay = useCallback(
    async (asset: Asset) => {
      setPlaybackFailed(false);
      const report = await runDownload([asset.id]);
      if (!report) {
        setPlaybackFailed(true);
        return;
      }

      const local = report.downloaded.find((item) => item.id === asset.id);
      if (local) {
        setViewing(local);
        setPlaybackFailed(false);
        return;
      }

      // A failure remains visible in the download notice; keep this dialog in
      // its actionable state so the user can retry. If the bytes were already
      // held under another row, the backend merged the duplicate and the grid
      // now points at that local copy.
      if (report.deduplicated > 0) setViewing(null);
      else if (report.failed.length > 0) setPlaybackFailed(true);
    },
    [runDownload],
  );

  const openNote = useCallback((asset: Asset) => {
    setEditingNote(asset);
    setNoteDraft(asset.note ?? "");
  }, []);

  const cancelNote = () => {
    setEditingNote(null);
    setNoteDraft("");
  };

  const saveNote = async (assetId: number) => {
    const draft = noteDraft;
    // Close first: the write is fast and local, and leaving the editor open
    // until the round trip returns makes typing feel like it stuck.
    setEditingNote(null);
    setNoteDraft("");
    try {
      const stored = await setNote(assetId, draft);
      // Patch in place rather than refetching the whole grid, which would
      // scroll the user away from what they were annotating.
      setAssets((prev) =>
        prev.map((a) => (a.id === assetId ? { ...a, note: stored } : a)),
      );
      if (searchFilter) await refresh();
    } catch (e) {
      setError(String(e));
    }
  };

  const selectFromPointer = useCallback((event: MouseEvent, id: number) => {
    event.stopPropagation();
    const additive = event.ctrlKey || event.metaKey;
    const anchor = selectionAnchor.current;

    if (event.shiftKey && anchor !== null) {
      const anchorIndex = sortedAssets.findIndex((asset) => asset.id === anchor);
      const clickedIndex = sortedAssets.findIndex((asset) => asset.id === id);
      if (anchorIndex !== -1 && clickedIndex !== -1) {
        const start = Math.min(anchorIndex, clickedIndex);
        const end = Math.max(anchorIndex, clickedIndex);
        const range = sortedAssets.slice(start, end + 1).map((asset) => asset.id);
        setSelected((previous) => {
          const next = additive ? new Set(previous) : new Set<number>();
          range.forEach((assetId) => next.add(assetId));
          return next;
        });
        return;
      }
    }

    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
    selectionAnchor.current = id;
  }, [sortedAssets]);

  const openViewer = useCallback((event: MouseEvent, asset: Asset) => {
    if (event.shiftKey || event.ctrlKey || event.metaKey) {
      selectFromPointer(event, asset.id);
      return;
    }
    setError(null);
    setPlaybackFailed(false);
    setViewing(asset);
  }, [selectFromPointer]);

  const findColour = useCallback((hex: string) => {
    if (activeBoardId !== null || searchFilter !== hex) setLoading(true);
    setActiveBoardId(null);
    setSourceFilter("all");
    setSearchQuery(hex);
    setSearchFilter(hex);
    clearSelection();
    window.scrollTo(0, 0);
  }, [activeBoardId, searchFilter, clearSelection]);

  const stepViewer = useCallback(
    (direction: -1 | 1) => {
      setError(null);
      setPlaybackFailed(false);
      setViewing((current) => {
        if (!current || sortedAssets.length < 2) return current;
        const index = sortedAssets.findIndex((asset) => asset.id === current.id);
        const next = index === -1
          ? direction === 1 ? 0 : sortedAssets.length - 1
          : (index + direction + sortedAssets.length) % sortedAssets.length;
        return sortedAssets[next];
      });
    },
    [sortedAssets],
  );

  const closeViewer = useCallback(async () => {
    if (document.fullscreenElement === viewerFrame.current) {
      await document.exitFullscreen().catch(() => {});
    }
    setViewing(null);
    setPlaybackFailed(false);
  }, []);

  const toggleViewerFullscreen = async () => {
    try {
      if (document.fullscreenElement === viewerFrame.current) {
        await document.exitFullscreen();
      } else {
        await viewerFrame.current?.requestFullscreen();
      }
    } catch {
      setError("Full screen is unavailable in this window.");
    }
  };

  const scrubFrame = useCallback(
    (direction: -1 | 1) => {
      const video = viewerVideo.current;
      if (!video || !viewing || viewing.kind !== "video" || !Number.isFinite(video.currentTime)) {
        return;
      }
      video.pause();
      setClipPreviewing(false);
      const frame = frameDurationSeconds.current;
      const lower = (viewing.clipStartMs ?? 0) / 1000;
      const naturalEnd = Number.isFinite(video.duration) ? video.duration : video.currentTime + frame;
      const upper = Math.max(lower, (viewing.clipEndMs ?? naturalEnd * 1000) / 1000);
      const lastFrame = Math.max(lower, upper - frame / 2);
      const next = Math.min(lastFrame, Math.max(lower, video.currentTime + direction * frame));
      video.currentTime = next;
      setViewerPositionMs(Math.round(next * 1000));
    },
    [viewing],
  );

  const openClipEditor = () => {
    const video = viewerVideo.current;
    if (!video || !viewing || viewing.kind !== "video" || viewing.clipSourceAssetId !== null) return;
    const duration = Math.round((Number.isFinite(video.duration) ? video.duration : 0) * 1000);
    if (duration <= 0) {
      setError("The video duration is not ready yet. Press play, then try again.");
      return;
    }
    const position = Math.min(Math.round(video.currentTime * 1000), Math.max(0, duration - 10));
    video.pause();
    setViewerDurationMs(duration);
    setClipStartMs(position);
    setClipEndMs(duration);
    setClipName("");
    setClipPreviewing(false);
    setClipOpen(true);
    setError(null);
  };

  const closeClipEditor = useCallback(() => {
    if (clipPreviewing) viewerVideo.current?.pause();
    setClipPreviewing(false);
    setClipOpen(false);
  }, [clipPreviewing]);

  const saveVideoClip = async () => {
    if (!viewing || viewing.kind !== "video") return;
    if (clipEndMs <= clipStartMs) {
      setError("Choose an end point after the start point.");
      return;
    }
    setCreatingClip(true);
    setError(null);
    try {
      const result =
        viewing.state === "linked"
          ? await createVirtualClip(
              viewing.id,
              clipStartMs,
              clipEndMs,
              clipName.trim() || null,
              activeBoardId,
              videoQualityUrl,
            )
          : await renderVideoClip(
              viewing.id,
              clipStartMs,
              clipEndMs,
              clipName.trim() || null,
              activeBoardId,
              clipPrecise,
            );
      setNotice({
        imported: 1,
        duplicates: 0,
        failed: [],
        clipped: result.asset.originalName ?? "Video clip",
      });
      setClipOpen(false);
      await refresh();
      await refreshBoards();
      setViewing((current) => current?.id === viewing.id ? result.asset : current);
    } catch (e) {
      setError(String(e));
    } finally {
      setCreatingClip(false);
    }
  };

  const takeVideoSnapshot = useCallback(async () => {
    if (!viewing || viewing.kind !== "video" || capturingFrame) return;
    const video = viewerVideo.current;
    if (!video || !Number.isFinite(video.currentTime)) {
      setError("The video is not ready for a snapshot yet.");
      return;
    }

    setCapturingFrame(true);
    setError(null);
    try {
      const positionMs = Math.max(0, Math.round(video.currentTime * 1000));
      const result =
        viewing.state === "linked"
          ? await captureRenderedVideoFrame(
              viewing.id,
              positionMs,
              await renderedFramePng(video),
              activeBoardId,
            )
          : await captureVideoFrame(viewing.id, positionMs, activeBoardId);
      setNotice({
        imported: result.duplicate ? 0 : 1,
        duplicates: result.duplicate ? 1 : 0,
        failed: [],
        captured: result.asset.originalName ?? "Video snapshot",
      });
      setViewerMessage(result.duplicate ? "Frame already in your library." : "Snapshot saved to Screenshots.");
      await refresh();
      await refreshBoards();
    } catch (e) {
      setError(String(e));
    } finally {
      setCapturingFrame(false);
    }
  }, [activeBoardId, capturingFrame, refresh, refreshBoards, viewing]);

  useEffect(() => {
    if (!viewing || confirmation || openboardTargets) return;
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.matches("input, textarea, select, [contenteditable='true']")) return;
      const key = event.key.toLowerCase();
      if (
        viewing.kind === "video" &&
        !event.ctrlKey &&
        !event.metaKey &&
        !event.altKey &&
        !event.repeat &&
        (key === "w" || key === "e")
      ) {
        event.preventDefault();
        scrubFrame(key === "w" ? -1 : 1);
      } else if (event.key === "ArrowLeft" && !clipOpen && target?.tagName !== "VIDEO") {
        event.preventDefault();
        stepViewer(-1);
      } else if (event.key === "ArrowRight" && !clipOpen && target?.tagName !== "VIDEO") {
        event.preventDefault();
        stepViewer(1);
      } else if (
        event.shiftKey &&
        !event.ctrlKey &&
        !event.metaKey &&
        key === "s" &&
        viewing.kind === "video" &&
        !event.repeat
      ) {
        event.preventDefault();
        void takeVideoSnapshot();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [clipOpen, confirmation, scrubFrame, stepViewer, takeVideoSnapshot, viewing, openboardTargets]);

  /** Selected references that still live on someone else's server. */
  const selectedLinked = useMemo(
    () =>
      assets
        .filter(
          (asset) =>
            selected.has(asset.id) &&
            asset.state === "linked" &&
            asset.clipSourceAssetId === null,
        )
        .map((asset) => asset.id),
    [assets, selected],
  );

  const showBoard = (id: number | null) => {
    if (id !== activeBoardId || searchFilter) setLoading(true);
    setActiveBoardId(id);
    setSearchFilter(null);
    setSearchQuery("");
    setShowDismissed(false);
    clearSelection();
    window.scrollTo(0, 0);
  };

  const refreshDismissed = useCallback(async () => {
    try {
      setDismissed(await listDismissed(500));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const openDismissed = async () => {
    setShowDismissed(true);
    clearSelection();
    window.scrollTo(0, 0);
    await refreshDismissed();
  };

  /** Lets a reference be offered by sync again. Does not restore it by itself. */
  const allowAgain = async (urls: string[]) => {
    try {
      await undismiss(urls);
      await refreshDismissed();
    } catch (e) {
      setError(String(e));
    }
  };

  const runSync = async () => {
    setSyncing(true);
    setNotice(null);
    setError(null);
    setSyncError(null);
    try {
      if (DEMO_MODE) {
        await new Promise((resolve) => window.setTimeout(resolve, 1200));
        const report = await importPaths(DEMO_X_PATHS);
        returnToLibrary();
        setNotice({
          imported: report.imported.length,
          duplicates: report.duplicates,
          failed: report.failed,
          syncedFrom: `${syncFolder || "All bookmarks"} · ${DEMO_X_PATHS.length} found`,
          images: report.imported.length,
          videos: 0,
          stoppedBecause: "Reached the end of this demo bookmark folder.",
          moreAvailable: false,
          scanned: `${DEMO_X_PATHS.length} posts over 1 page`,
        });
        setSyncOpen(false);
        await refresh();
        await refreshBoards();
        return;
      }
      const report = await syncFromX({
        limit: syncBatch,
        folder: syncFolder || undefined,
        from: syncFrom || undefined,
        to: syncTo || undefined,
        kinds: syncKinds,
        download: syncDownload,
      });
      // A sync always lands in the library, so show it there rather than
      // leaving the user on a board that did not change.
      returnToLibrary();
      setNotice({
        imported: report.imported,
        duplicates: report.duplicates,
        dismissed: report.dismissed,
        failed: report.failed,
        syncedFrom: `${report.source} · ${report.found} found`,
        images: report.images,
        videos: report.videos,
        stoppedBecause: report.stoppedBecause,
        moreAvailable: report.moreAvailable,
        scanned: `${report.postsScanned} posts over ${report.pages} page${
          report.pages === 1 ? "" : "s"
        }`,
      });
      setSyncOpen(false);
      await refresh();
      await refreshBoards();
    } catch (e) {
      setSyncError(String(e));
      setError(String(e));
    } finally {
      setSyncing(false);
    }
  };

  const addSelectionTo = async (boardId: number) => {
    try {
      await addToBoard(boardId, [...selected]);
      clearSelection();
      await refreshBoards();
      if (activeBoardId !== null) await refresh();
    } catch (e) {
      setError(String(e));
    }
  };

  const editBoard = (next: BoardDialog) => {
    setBoardName(next.kind === "rename" ? next.board.name : "");
    setBoardError(null);
    setBoardDialog(next);
  };

  const saveBoard = async () => {
    const name = boardName.trim();
    if (!boardDialog || !name || boardBusy) return;
    setBoardBusy(true);
    setBoardError(null);
    try {
      if (boardDialog.kind === "rename") {
        await renameBoard(boardDialog.board.id, name);
      } else {
        const board = await createBoard(name);
        if (boardDialog.assetIds.length) await addToBoard(board.id, boardDialog.assetIds);
        showBoard(board.id);
        // The get-or-create command can return the board already being viewed.
        if (activeBoardId === board.id) await refresh();
      }
      await refreshBoards();
      setBoardDialog(null);
    } catch (e) {
      setBoardError(String(e));
    } finally {
      setBoardBusy(false);
    }
  };

  const askDeleteBoard = (board: Board) => setConfirmation({
    title: "Delete board?",
    detail: `“${board.name}” will be removed. Its references will stay in your library.`,
    action: "Delete board",
    danger: true,
    run: async () => {
      await deleteBoard(board.id);
      if (activeBoardId === board.id) showBoard(null);
      await refreshBoards();
    },
  });

  const removeSelectionFromBoard = async () => {
    if (activeBoardId === null) return;
    try {
      await removeFromBoard(activeBoardId, [...selected]);
      clearSelection();
      await refresh();
      await refreshBoards();
    } catch (e) {
      setError(String(e));
    }
  };

  const moveSelectionTo = async (toBoardId: number) => {
    if (activeBoardId === null) return;
    try {
      await moveToBoard(activeBoardId, toBoardId, [...selected]);
      clearSelection();
      await refresh();
      await refreshBoards();
    } catch (e) {
      setError(String(e));
    }
  };

  const requestDelete = (items: Asset[], fromViewer = false) => {
    if (items.length === 0) return;
    const single = items.length === 1;
    const fromSource = items.filter((asset) => asset.remoteUrl || asset.sourceUrl).length;
    setConfirmation({
      title: single ? "Delete this reference?" : `Delete ${items.length} references?`,
      detail: single
        ? "This removes the reference from all boards and erases Burrow’s copy. Your original file stays on disk."
        : "This removes these references from all boards and erases Burrow’s copies. Your original files stay on disk.",
      extra: fromSource > 0
        ? "Linked references will also be skipped on future syncs. You can allow them again from Dismissed."
        : undefined,
      action: single ? "Delete reference" : `Delete ${items.length} references`,
      danger: true,
      run: async () => {
        // Release the video before unlinking the file on Windows.
        if (fromViewer) await closeViewer();
        const report = await deleteAssets(items.map((asset) => asset.id));
        clearSelection();
        setNotice({
          imported: 0,
          duplicates: 0,
          failed: report.orphanedFiles.map((path) => ({
            path,
            reason: "Reference removed, but its stored file could not be deleted.",
          })),
          deleted: report.deleted,
          dismissed: report.dismissed,
          bytesFreed: report.bytesFreed,
        });
        await refresh();
        await refreshBoards();
      },
    });
  };

  const runConfirmation = async () => {
    if (!confirmation) return;
    setConfirmation(null);
    try {
      await confirmation.run();
    } catch (e) {
      setError(String(e));
    }
  };

  const openConnection = () => {
    setConnectError(null);
    setConnectOpen(true);
  };

  const closeConnection = () => {
    setConnectOpen(false);
    setAuthTokenInput("");
    setCt0Input("");
  };

  const openSync = () => {
    if (!xState?.connected) { openConnection(); return; }
    setSyncError(null);
    setSyncOpen(true);
    if (folders.length || foldersLoading) return;
    setFoldersLoading(true);
    setFoldersError(null);
    (DEMO_MODE
      ? Promise.resolve(["a16z", "Design references", "Future of media"])
      : xFolders())
      .then(setFolders)
      .catch((e) => setFoldersError(String(e)))
      .finally(() => setFoldersLoading(false));
  };

  const openLinkDialog = () => {
    setLinkError(null);
    setLinkOpen(true);
  };

  const openStorageFolder = async (folder: "x" | "screenshots") => {
    try {
      const separator = root.includes("\\") ? "\\" : "/";
      await openPath(folder === "x" ? await xDownloadsFolder() : `${root}${separator}Screenshots`);
    } catch (e) {
      setError(`Could not open the folder: ${String(e)}`);
    }
  };

  const activeColorQuery = normalizedColorQuery(searchFilter);
  const referenceCount = sortedAssets.length;
  const viewTitle = showDismissed ? "Dismissed" : activeBoard?.name ?? "All references";
  const heading = showDismissed ? `${dismissed.length} kept out of sync`
    : loading ? (searchFilter ? "Searching…" : "Loading…")
    : `${referenceCount.toLocaleString()} ${searchFilter ? (referenceCount === 1 ? "match" : "matches") : (referenceCount === 1 ? "reference" : "references")}`;
  const operation = importingCount !== null
    ? `Importing ${importingCount} file${importingCount === 1 ? "" : "s"}…`
    : addingLinks ? "Adding links…"
    : syncing ? "Syncing X bookmarks…"
    : downloading.size ? `Downloading ${downloading.size}…`
    : null;
  const activeSort = SORT_OPTIONS.find((option) => option.key === sortKey)!;
  const viewerIndex = viewing ? sortedAssets.findIndex((asset) => asset.id === viewing.id) : -1;
  const syncDatesInvalid = Boolean(syncFrom && syncTo && syncFrom > syncTo);
  const showOpenboard = async (ids: number[]) => {
    if (openboardBusy) return;
    viewerVideo.current?.pause();
    setOpenboardTargets(ids);
    setOpenboardBusy(true);
    setOpenboardConnection(null);
    setOpenboardError(null);
    setOpenboardMessage(null);
    try {
      const status = await openboardStatus();
      setOpenboardConnection(status);
      setOpenboardPort(status.port);
      if (status.connected) {
        const boards = await openboardBoards();
        setOpenboardList(boards);
        setOpenboardChoice(boards[0]?.id ?? "");
      }
    } catch (e) { setOpenboardError(String(e)); }
    finally { setOpenboardBusy(false); }
  };
  const connectOpenboard = async () => {
    if (openboardBusy) return;
    setOpenboardBusy(true); setOpenboardError(null);
    try {
      const status = await pairOpenboard(openboardCode, openboardPort);
      setOpenboardConnection(status); setOpenboardCode("");
      const boards = await openboardBoards();
      setOpenboardList(boards); setOpenboardChoice(boards[0]?.id ?? "");
    } catch (e) { setOpenboardError(String(e)); }
    finally { setOpenboardBusy(false); }
  };
  const sendOpenboard = async () => {
    if (!openboardTargets?.length || !openboardChoice || openboardBusy) return;
    setOpenboardBusy(true); setOpenboardError(null);
    try {
      const report = await sendToOpenboard(openboardTargets, openboardChoice, openboardCopy);
      setOpenboardMessage(`${report.added} added to “${report.boardTitle}”${report.duplicates ? `; ${report.duplicates} already there` : ""}.`);
    } catch (e) { setOpenboardError(String(e)); }
    finally { setOpenboardBusy(false); }
  };
  const xConnectionLabel = xChecking ? "Checking…" : xState?.connected ? "Connected" : "Connect account";

  return (
    <div className={`app${dragging ? " app--dragging" : ""}`}>
      <aside className="rail" id="library-navigation" aria-label="Library navigation">
        <div className="rail__brand">
          <img src={burrowMark} alt="" width={32} height={32} />
          <span>Burrow</span>
        </div>

        <div className="rail__scroll">
          <nav className="rail__nav" aria-label="Library">
            <button type="button" className={`rail__item${activeBoardId === null && !showDismissed ? " rail__item--active" : ""}`}
              aria-current={activeBoardId === null && !showDismissed ? "page" : undefined} onClick={() => showBoard(null)}>
              <Icon name="stack" />
              <span className="rail__name">All references</span>
            </button>
            <button type="button" className={`rail__item${showDismissed ? " rail__item--active" : ""}`}
              aria-current={showDismissed ? "page" : undefined} onClick={() => void openDismissed()}>
              <Icon name="archive" />
              <span className="rail__name">Dismissed</span>
            </button>
          </nav>

          <div className="rail__heading">
            <h2 id="boards-heading">Boards</h2>
            <button type="button" className="iconButton" aria-label="New board" title="New board"
              onClick={() => editBoard({ kind: "create", assetIds: [] })}>
              <Icon name="plus" size={16} />
            </button>
          </div>
          <nav className="rail__nav" aria-labelledby="boards-heading">
            {boards.length === 0 && <p className="rail__empty">Create a board to group references for a project.</p>}
            {boards.map((board) => {
              const active = !showDismissed && activeBoardId === board.id;
              return (
                <button type="button" className={`rail__item rail__item--board${active ? " rail__item--active" : ""}`}
                  key={board.id} aria-current={active ? "page" : undefined} title={board.name} onClick={() => showBoard(board.id)}>
                  {board.coverThumbPath ? (
                    <img className="rail__cover" src={thumbUrl({ thumbPath: board.coverThumbPath } as Asset)} alt="" loading="lazy" />
                  ) : (
                    <span className="rail__cover rail__cover--empty"><Icon name="folder" size={14} /></span>
                  )}
                  <span className="rail__name">{board.name}</span>
                  <span className="rail__count">{board.itemCount.toLocaleString()}</span>
                </button>
              );
            })}
          </nav>
        </div>

        <div className="rail__foot">
          <button type="button" className="button button--quiet rail__openboard" disabled={openboardBusy} onClick={() => void showOpenboard([])}>
            <Icon name="external" size={16} /> Openboard
          </button>
          <div className="rail__x">
            <button type="button" className="rail__xStatus" aria-haspopup="dialog"
              title="Manage X connection" onClick={openConnection}>
              <span className="rail__xIcon"><Icon name="x" size={15} /></span>
              <span className="rail__xText">
                <strong>X bookmarks</strong>
                <small><i className={xState?.connected ? "is-connected" : ""} />{xConnectionLabel}</small>
              </span>
            </button>
            <button type="button" className="button button--quiet rail__sync" aria-label="Sync X bookmarks"
              title={xState?.connected ? "Sync X bookmarks" : "Connect X to sync bookmarks"}
              disabled={!xState?.connected || xChecking} onClick={openSync}>
              <Icon name="sync" size={15} /> Sync
            </button>
          </div>
          <div className="rail__utilities">
            {root && (
              <Popover label="Open file locations" align="start" position="above" buttonClass="button button--quiet rail__files"
                trigger={<><Icon name="folder" size={17} /><span>Files</span><Icon name="chevron" size={13} /></>}>
                {(close) => <>
                  <button type="button" className="popover__option" onClick={() => { close(); void openStorageFolder("screenshots"); }}>
                    <Icon name="camera" size={16} /> Screenshots <Icon name="external" size={14} />
                  </button>
                  <button type="button" className="popover__option" onClick={() => { close(); void openStorageFolder("x"); }}>
                    <Icon name="download" size={16} /> X downloads <Icon name="external" size={14} />
                  </button>
                  <div className="popover__location">
                    <strong>Library location</strong>
                    <span title={root}>{root}</span>
                  </div>
                </>}
              </Popover>
            )}
            <span className="rail__utilitiesSpacer" />
            <button type="button" className="iconButton" title="Keyboard shortcuts" aria-label="Keyboard shortcuts"
              aria-haspopup="dialog" onClick={() => { setShortcutsOpen(true); }}>
              <Icon name="keyboard" />
            </button>
            <button type="button" className="iconButton"
              onClick={() => setTheme((current) => current === "light" ? "dark" : "light")}
              aria-label={theme === "light" ? "Switch to dark mode" : "Switch to light mode"}
              title={theme === "light" ? "Switch to dark mode" : "Switch to light mode"}>
              <Icon name={theme === "light" ? "moon" : "sun"} />
            </button>
          </div>
        </div>
      </aside>

      <main className={`main${selected.size ? " main--selecting" : ""}`} aria-label="Reference library">
        <header className="bar">
          <div className="bar__heading">
            <div className="bar__identity">
              <h1 title={viewTitle}>{viewTitle}</h1>
              <span className="bar__count" aria-live="polite">{heading}</span>
            </div>
            {activeBoard && !showDismissed && (
              <Popover label="Board options" align="start" buttonClass="iconButton" trigger={<Icon name="more" />}>
                {(close) => <>
                  <button type="button" className="popover__option" onClick={() => { close(); editBoard({ kind: "rename", board: activeBoard }); }}>
                    <Icon name="edit" size={16} /> Rename board
                  </button>
                  <button type="button" className="popover__option popover__option--danger" onClick={() => { close(); askDeleteBoard(activeBoard); }}>
                    <Icon name="trash" size={16} /> Delete board…
                  </button>
                </>}
              </Popover>
            )}
            {!showDismissed && (
              <div className="bar__actions">
                <button type="button" className="button bar__addLink" aria-label="Add link" aria-haspopup="dialog"
                  title="Add link" disabled={addingLinks} onClick={openLinkDialog}>
                  <Icon name="link" /><span>Add link</span>
                </button>
                <button type="button" className="button button--primary bar__addFiles" aria-label="Add files"
                  title="Add files" disabled={importingCount !== null} onClick={() => void pickMedia()}>
                  <Icon name="plus" /><span>Add files</span>
                </button>
              </div>
            )}
          </div>
          {!showDismissed && (
            <div className="bar__tools">
              <form className="search" role="search" onSubmit={(event) => { event.preventDefault(); applySearch(searchQuery); }}>
                {activeColorQuery
                  ? <span className="search__colour" title={activeColorQuery} style={{ background: activeColorQuery }} />
                  : <Icon name="search" size={18} />}
                <input ref={searchInput} type="search" value={searchQuery} spellCheck={false}
                  onChange={(event) => setSearchQuery(event.target.value)}
                  placeholder={activeBoard ? "Search this board…" : "Search names, notes, links or #hex…"}
                  aria-label={activeBoard ? "Search this board" : "Search library"} aria-keyshortcuts="Control+K Meta+K" />
                {searchQuery ? (
                  <button type="button" className="iconButton" title="Clear search" aria-label="Clear search"
                    onClick={() => { setSearchQuery(""); applySearch(""); searchInput.current?.focus(); }}>
                    <Icon name="close" size={15} />
                  </button>
                ) : <kbd className="search__hint">Ctrl K</kbd>}
              </form>
              <label className="bar__source" title="Filter by source">
                <select value={sourceFilter} aria-label="Filter references by source" onChange={(event) => {
                  setSourceFilter(event.target.value as SourceFilter);
                  clearSelection();
                }}>
                  <option value="all">All sources</option>
                  <option value="local">My files</option>
                  <option value="x">From X</option>
                  <option value="links">Other links</option>
                </select>
              </label>
              <Popover label={`Sort references: ${activeSort.label}, ${directionLabel(sortKey, sortDirection)}`} buttonClass="button bar__sort"
                trigger={<><Icon name="sort" size={17} /><span>Sort</span><Icon name={sortDirection === "asc" ? "arrowUp" : "arrowDown"} size={14} /></>}>
                {(close) => <>
                  <p className="popover__heading">Sort by</p>
                  <div role="group" aria-label="Sort by">
                    {SORT_OPTIONS.map(({ key, label }) => (
                      <button key={key} type="button" className="popover__option" aria-pressed={sortKey === key} onClick={() => {
                        if (sortKey !== key) { setSortKey(key); setSortDirection(defaultDirection(key)); }
                        close();
                      }}>
                        <span>{label}</span>{sortKey === key && <Icon name="check" size={16} />}
                      </button>
                    ))}
                  </div>
                  {sortKey === "xSaved" && <p className="popover__hint">X provides the order of your bookmarks.</p>}
                  <div className="popover__divider" />
                  <button type="button" className="popover__option" onClick={() => setSortDirection((value) => value === "asc" ? "desc" : "asc")}
                    aria-label={`Reverse sort order: ${directionLabel(sortKey, sortDirection)}`}>
                    <span>{directionLabel(sortKey, sortDirection)}</span>
                    <Icon name={sortDirection === "asc" ? "arrowUp" : "arrowDown"} size={16} />
                  </button>
                </>}
              </Popover>
              <div className="viewSwitch" role="group" aria-label="Library layout">
                <button type="button" className="iconButton" aria-label="Gallery view" title="Gallery view"
                  aria-pressed={viewLayout === "grid"} onClick={() => setViewLayout("grid")}><Icon name="grid" size={16} /></button>
                <button type="button" className="iconButton" aria-label="List view" title="List view"
                  aria-pressed={viewLayout === "list"} onClick={() => setViewLayout("list")}><Icon name="list" size={18} /></button>
              </div>
            </div>
          )}
          {operation && <div className="operation" role="status"><span className="spinner" />{operation}</div>}
        </header>

        {error && !viewing && (
          <div className="banner banner--error" role="alert">
            <Icon name="warning" size={16} /> <span>{error}</span>
            <button type="button" className="iconButton banner__dismiss" onClick={() => setError(null)}
              aria-label="Dismiss error" title="Dismiss error"><Icon name="close" size={15} /></button>
          </div>
        )}

        {notice && (
          <div className="banner" role="status">
            {notice.clipped ? (
              <>
                Clip saved: <strong>{notice.clipped}</strong>
              </>
            ) : notice.captured ? (
              <>
                Snapshot saved: <strong>{notice.captured}</strong>
                {notice.duplicates > 0 && <> · already in library</>}
              </>
            ) : notice.deleted !== undefined ? (
              <>
                <strong>{notice.deleted}</strong> deleted
                {notice.bytesFreed ? <> · {formatBytes(notice.bytesFreed)} freed</> : null}
                {notice.dismissed ? (
                  <> · {notice.dismissed} will not be re-synced</>
                ) : null}
              </>
            ) : notice.downloaded !== undefined ? (
              <>
                <strong>{notice.downloaded}</strong> downloaded
                {notice.bytesWritten ? <> · {formatBytes(notice.bytesWritten)}</> : null}
                {/* Not a failure: the bytes were already here, so the link was
                    merged into the copy that has them. */}
                {notice.deduplicated ? (
                  <> · {notice.deduplicated} already in library</>
                ) : null}
              </>
            ) : (
              <>
                <strong>{notice.imported}</strong> imported
                {notice.duplicates > 0 && <> · {notice.duplicates} already in library</>}
                {notice.images !== undefined && (notice.images > 0 || notice.videos! > 0) && (
                  <> ({notice.images} image{notice.images === 1 ? "" : "s"},{" "}
                  {notice.videos} video{notice.videos === 1 ? "" : "s"})</>
                )}
                {notice.dismissed ? (
                  <> · {notice.dismissed} skipped (deleted before)</>
                ) : null}
                {notice.syncedFrom && <> · from {notice.syncedFrom}</>}
                {/* The line that answers "why didn't it get everything?".
                    Without it, a limit and an exhausted list look identical. */}
                {notice.stoppedBecause && (
                  <div className="banner__why">
                    {notice.stoppedBecause}
                    {notice.scanned && <> · {notice.scanned}</>}
                    {notice.moreAvailable && (
                      <> · <b>ask for a larger number to get more</b></>
                    )}
                  </div>
                )}
              </>
            )}
            {notice.failed.length > 0 && <> · {notice.failed.length} failed</>}
            <button
              type="button"
              className="iconButton banner__dismiss"
              onClick={() => setNotice(null)}
              aria-label="Dismiss"
            >
              <Icon name="close" size={15} />
            </button>
            {notice.failed.length > 0 && (
              <ul className="banner__failures">
                {notice.failed.slice(0, 8).map((f) => (
                  <li key={f.path}>
                    <code>{f.path}</code> — {f.reason}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        {showDismissed ? (
          <section className="dismissed">
            <p className="dismissed__lede">References you delete from a link or from X stay out of future syncs. Allow one again to make it eligible for the next sync.</p>
            {dismissed.length === 0 ? (
              <div className="dismissed__empty"><Icon name="archive" size={22} /><div><strong>Nothing dismissed</strong><p>Linked references you delete will appear here.</p></div></div>
            ) : (
              <>
                <div className="dismissed__bar">
                  <span>{dismissed.length} reference{dismissed.length === 1 ? "" : "s"}</span>
                  <button type="button" className="button" onClick={() => setConfirmation({
                    title: "Allow all references again?",
                    detail: `Future syncs may pick up these ${dismissed.length} references again.`,
                    action: "Allow all",
                    run: () => allowAgain([]),
                  })}>Allow all again</button>
                </div>
                <ul className="dismissed__list">
                  {dismissed.map((item) => (
                    <li className="dismissed__row" key={item.remoteUrl}>
                      <Icon name="link" />
                      <span className="dismissed__text">
                        <span className="dismissed__title">{item.title ?? item.pageUrl ?? "Untitled reference"}</span>
                        <span className="dismissed__url">{item.pageUrl ?? item.remoteUrl}</span>
                      </span>
                      <button type="button" className="button" onClick={() => void allowAgain([item.remoteUrl])}>Allow again</button>
                    </li>
                  ))}
                </ul>
              </>
            )}
          </section>
        ) : loading ? (
          <div className={`grid${viewLayout === "list" ? " grid--list" : ""}`} aria-hidden="true">
            {Array.from({ length: 6 }, (_, i) => <div className="skeleton" key={i}><span /><span /></div>)}
          </div>
        ) : !referenceCount ? (
          <section className="empty">
            <div className="empty__mark"><Icon name={searchFilter ? "search" : activeBoard ? "folder" : "stack"} size={28} /></div>
            <h2>{searchFilter ? "No matching references" : sourceFilter !== "all" ? "No references from this source" : activeBoard ? "This board is empty" : "Start your reference library"}</h2>
            <p>{searchFilter
              ? activeColorQuery ? "Try a nearby shade or clear your colour search." : "Try a shorter name, a different word, or a hex colour."
              : sourceFilter !== "all" ? "Show all sources to see the rest of this view."
              : activeBoard ? "Select references in your library, then choose Add to board."
              : "Drop images, videos, or a folder here. You can also paste a link to save a reference."}</p>
            <div className="empty__actions">
              {searchFilter ? (
                <button type="button" className="button" onClick={() => { setSearchQuery(""); applySearch(""); }}>Clear search</button>
              ) : sourceFilter !== "all" ? (
                <button type="button" className="button" onClick={() => setSourceFilter("all")}>Show all sources</button>
              ) : activeBoard ? (
                <button type="button" className="button" onClick={() => showBoard(null)}>Browse library</button>
              ) : (
                <>
                  <button type="button" className="button button--primary" disabled={importingCount !== null} onClick={() => void pickMedia()}><Icon name="plus" /> Add files</button>
                  <button type="button" className="button" onClick={openLinkDialog}><Icon name="link" /> Add link</button>
                </>
              )}
            </div>
          </section>
        ) : (
          <LibraryGallery assets={sortedAssets} selected={selected} downloading={downloading} layout={viewLayout} sortKey={sortKey}
            onOpen={openViewer} onSelect={selectFromPointer} onNote={openNote} onDownload={runDownload} onColour={findColour} />
        )}
      </main>

      {linkOpen && (
        <Modal label="Add links" onClose={() => setLinkOpen(false)}>
          <DialogHeader title="Add links" description="Save a reference without downloading the original." onClose={() => setLinkOpen(false)} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void runAddLinks(urlsIn(linkInput)); }}>
            <label className="field">
              <span>Links</span>
              <textarea value={linkInput} data-autofocus rows={4} spellCheck={false} disabled={addingLinks}
                placeholder="Paste one or more URLs" onChange={(event) => setLinkInput(event.target.value)} />
            </label>
            <p className="fieldHint">Supports Vimeo videos, public Instagram videos, X posts, YouTube, Spotify, Apple Music, and media links.</p>
            {linkError && <p className="inlineError" role="alert">{linkError}</p>}
            <div className="dialog__actions">
              <button className="button" type="button" onClick={() => setLinkOpen(false)}>{addingLinks ? "Close" : "Cancel"}</button>
              <button className="button button--primary" type="submit" disabled={addingLinks || !urlsIn(linkInput).length}>
                {addingLinks ? "Adding…" : urlsIn(linkInput).length > 1 ? `Add ${urlsIn(linkInput).length} links` : "Add link"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {boardDialog && (
        <Modal label={boardDialog.kind === "rename" ? "Rename board" : "New board"} onClose={() => { if (!boardBusy) setBoardDialog(null); }}>
          <DialogHeader title={boardDialog.kind === "rename" ? "Rename board" : "New board"}
            description={boardDialog.kind === "create" && boardDialog.assetIds.length
              ? `Add ${boardDialog.assetIds.length} selected reference${boardDialog.assetIds.length === 1 ? "" : "s"} to a new board.`
              : undefined}
            onClose={() => { if (!boardBusy) setBoardDialog(null); }} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void saveBoard(); }}>
            <label className="field"><span>Board name</span>
              <input value={boardName} maxLength={160} onChange={(event) => setBoardName(event.target.value)}
                placeholder="e.g. Title sequences" data-autofocus disabled={boardBusy} onFocus={(event) => event.currentTarget.select()} />
            </label>
            {boardError && <p className="inlineError" role="alert">{boardError}</p>}
            <div className="dialog__actions">
              <button type="button" className="button" disabled={boardBusy} onClick={() => setBoardDialog(null)}>Cancel</button>
              <button type="submit" className="button button--primary" disabled={boardBusy || !boardName.trim()}>
                {boardBusy ? "Saving…" : boardDialog.kind === "rename" ? "Save name" : "Create board"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {editingNote && (
        <Modal label="Reference note" onClose={cancelNote}>
          <DialogHeader title="Reference note" description={editingNote.originalName ?? "Untitled reference"} onClose={cancelNote} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void saveNote(editingNote.id); }}>
            <label className="field"><span>Note</span>
              <textarea data-autofocus value={noteDraft} rows={5} placeholder="What would you like to remember?"
                onChange={(event) => setNoteDraft(event.target.value)} onKeyDown={(event) => {
                  if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) { event.preventDefault(); void saveNote(editingNote.id); }
                }} />
            </label>
            <div className="dialog__actions">
              <button type="button" className="button" onClick={cancelNote}>Cancel</button>
              <button type="submit" className="button button--primary">Save note</button>
            </div>
          </form>
        </Modal>
      )}

      {connectOpen && (
        <Modal label="X connection" onClose={closeConnection}>
          <DialogHeader title={DEMO_MODE ? "Connect X (demo)" : "X connection"}
            description={xState?.connected ? "Your X account is connected." : "Connect your account to sync bookmarks."}
            onClose={closeConnection} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void connectX(); }}>
            {DEMO_MODE ? (
              <label className="field"><span>Demo account</span><input value="@a16z-demo" readOnly /></label>
            ) : (
              <>
                <details className="formDetails" open={!xState?.hasSession}>
                  <summary>Find your session cookies</summary>
                  <ol>
                    <li>Open <code>x.com</code> in a browser where you’re signed in.</li>
                    <li>Press <kbd>F12</kbd> and choose <strong>Application</strong>.</li>
                    <li>Under <strong>Cookies</strong>, select <strong>https://x.com</strong>.</li>
                    <li>Copy the values for <code>auth_token</code> and <code>ct0</code>.</li>
                  </ol>
                </details>
                <div className="formColumns">
                  <label className="field"><span>auth_token</span><input type="password" value={authTokenInput}
                    spellCheck={false} autoComplete="off" placeholder="Paste auth_token" onChange={(event) => setAuthTokenInput(event.target.value)} /></label>
                  <label className="field"><span>ct0</span><input type="password" value={ct0Input}
                    spellCheck={false} autoComplete="off" placeholder="Paste ct0" onChange={(event) => setCt0Input(event.target.value)} /></label>
                </div>
                <p className="fieldHint">Burrow stores these on this device and sends them only to X. Treat them like a password.</p>
              </>
            )}
            {(connectError || (!xChecking && xState?.hasSession && !xState.connected && xState.detail)) &&
              <p className="inlineError" role="alert">{connectError ?? xState?.detail}</p>}
            <div className="dialog__actions">
              {xState?.hasSession && <button type="button" className="button button--dangerText dialog__secondary" disabled={xChecking}
                onClick={() => void disconnectX()}>Disconnect</button>}
              <button type="submit" className="button button--primary"
                disabled={xChecking || (!DEMO_MODE && (!authTokenInput.trim() || !ct0Input.trim()))}>
                {xChecking ? "Checking connection…" : xState?.hasSession ? "Reconnect" : "Connect X"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {syncOpen && (
        <Modal label="Sync X bookmarks" onClose={() => setSyncOpen(false)}>
          <DialogHeader title="Sync X bookmarks" description="Choose what to bring into your library." onClose={() => setSyncOpen(false)} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); if (!syncing && !syncDatesInvalid) void runSync(); }}>
            <fieldset className="syncModes" disabled={syncing}>
              <legend>Save as</legend>
              <label className="syncMode"><input type="radio" name="sync-mode" checked={!syncDownload} onChange={() => setSyncDownload(false)} />
                <span><strong>Linked previews</strong><small>See thumbnails and stream videos as needed.</small></span></label>
              <label className="syncMode"><input type="radio" name="sync-mode" checked={syncDownload} onChange={() => setSyncDownload(true)} />
                <span><strong>Downloaded originals</strong><small>Save the full files to watch offline.</small></span></label>
            </fieldset>
            <fieldset className="formColumns" disabled={syncing}>
              <label className="field"><span>Bookmarks</span><select value={syncFolder} onChange={(event) => setSyncFolder(event.target.value)}>
                <option value="">All bookmarks</option>
                {folders.map((folder) => <option key={folder} value={folder}>{folder}</option>)}
              </select></label>
              <label className="field"><span>Media</span><select value={syncKinds} onChange={(event) => setSyncKinds(event.target.value as SyncKinds)}>
                <option value="all">Images and videos</option><option value="images">Images</option><option value="videos">Videos</option>
              </select></label>
            </fieldset>
            {foldersLoading && <p className="fieldHint">Looking for bookmark folders…</p>}
            {foldersError && <p className="fieldHint">Bookmark folders are unavailable. You can still sync all bookmarks.</p>}
            <fieldset className="syncLimit" disabled={syncing}>
              <label className="field"><span>Item limit</span><input type="number" min={0} max={MAX_SYNC_BATCH} step={1}
                value={syncBatch} aria-label="Item limit (0 for all bookmarks)" onChange={(event) => {
                  const n = Number(event.target.value);
                  if (Number.isFinite(n)) setSyncBatch(Math.max(0, Math.min(MAX_SYNC_BATCH, Math.floor(n))));
                }} /></label>
              <div className="syncLimit__presets" role="group" aria-label="Item limit presets">
                {SYNC_BATCH_OPTIONS.map((n) => <button key={n} type="button" className="button button--quiet"
                  aria-pressed={syncBatch === n} onClick={() => setSyncBatch(n)}>{n}</button>)}
                <button type="button" className="button button--quiet" aria-pressed={syncBatch === 0} onClick={() => setSyncBatch(0)}>All</button>
              </div>
            </fieldset>
            <details className="formDetails" open={syncFrom || syncTo ? true : undefined}>
              <summary>Filter by date posted</summary>
              <fieldset className="formColumns" disabled={syncing}>
                <label className="field"><span>From</span><input type="date" value={syncFrom} onChange={(event) => setSyncFrom(event.target.value)} /></label>
                <label className="field"><span>Through</span><input type="date" value={syncTo} onChange={(event) => setSyncTo(event.target.value)} /></label>
              </fieldset>
            </details>
            {(syncError || syncDatesInvalid) && <p className="inlineError" role="alert">{syncError ?? "Choose an end date on or after the start date."}</p>}
            <div className="dialog__actions">
              <button type="button" className="button" onClick={() => setSyncOpen(false)}>{syncing ? "Keep browsing" : "Cancel"}</button>
              <button type="submit" className="button button--primary" disabled={syncing || syncDatesInvalid}>
                <Icon name="sync" size={17} /> {syncing ? "Syncing…" : "Start sync"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {shortcutsOpen && (
        <Modal label="Keyboard shortcuts" onClose={() => setShortcutsOpen(false)}>
          <DialogHeader title="Keyboard shortcuts" onClose={() => setShortcutsOpen(false)} />
          <dl className="shortcuts">
            <div><dt>Search this view</dt><dd><kbd>Ctrl</kbd> <kbd>K</kbd></dd></div>
            <div><dt>Paste a link into the library</dt><dd><kbd>Ctrl</kbd> <kbd>V</kbd></dd></div>
            <div><dt>Toggle a reference in the selection</dt><dd><kbd>Ctrl</kbd> + click</dd></div>
            <div><dt>Select a range of references</dt><dd><kbd>Shift</kbd> + click</dd></div>
            <div><dt>Previous / next reference in the viewer</dt><dd><kbd>←</kbd> <kbd>→</kbd></dd></div>
            <div><dt>Previous / next video frame</dt><dd><kbd>W</kbd> <kbd>E</kbd></dd></div>
            <div><dt>Save a video snapshot</dt><dd><kbd>Shift</kbd> <kbd>S</kbd></dd></div>
            <div><dt>Go back or close a dialog</dt><dd><kbd>Esc</kbd></dd></div>
          </dl>
        </Modal>
      )}

      {selected.size > 0 && (
        <div className="tray" role="group" aria-label="Selected references">
          <span className="tray__count">
            <Icon name="check" size={15} /> {selected.size} selected
          </span>
          <button type="button" className="button" disabled={openboardBusy} onClick={() => void showOpenboard([...selected])}>
            <Icon name="external" size={16} /> Send to Openboard
          </button>

          <select
            className="tray__picker"
            aria-label="Add selected references to board"
            defaultValue=""
            onChange={(e) => {
              const value = e.target.value;
              e.target.value = "";
              if (value === "__new") editBoard({ kind: "create", assetIds: [...selected] });
              else if (value) void addSelectionTo(Number(value));
            }}
          >
            <option value="" disabled>
              Add to board…
            </option>
            {boards.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
              </option>
            ))}
            <option value="__new">＋ New board…</option>
          </select>

          {/* Moving only makes sense from a board — from the library there is
              no source to move out of, which is what "Add to board" is for. */}
          {activeBoard && boards.length > 1 && (
            <select
              className="tray__picker"
              aria-label="Move selected references to board"
              defaultValue=""
              onChange={(e) => {
                const value = e.target.value;
                e.target.value = "";
                if (value) void moveSelectionTo(Number(value));
              }}
            >
              <option value="" disabled>
                Move to…
              </option>
              {boards
                .filter((b) => b.id !== activeBoard.id)
                .map((b) => (
                  <option key={b.id} value={b.id}>
                    {b.name}
                  </option>
                ))}
            </select>
          )}

          {activeBoard && (
            <button type="button" className="button" onClick={() => void removeSelectionFromBoard()}>
              Remove from board
            </button>
          )}

          {selectedLinked.length > 0 && (
            <button
              type="button"
              className="button"
              disabled={downloading.size > 0}
              onClick={() => void runDownload(selectedLinked)}
              title="Fetch the media for the linked references in this selection"
            >
              {downloading.size > 0
                ? `Downloading ${downloading.size}…`
                : `Download ${selectedLinked.length}`}
            </button>
          )}

          <button
            type="button"
            className="button button--dangerText"
            onClick={() => requestDelete(assets.filter((asset) => selected.has(asset.id)))}
            title="Erase from the library and delete the stored files"
          >
            <Icon name="trash" size={16} /> Delete…
          </button>

          <button type="button" className="button button--quiet tray__clear" onClick={clearSelection}>
            Clear
          </button>
        </div>
      )}

      {dragging && (
        <div className="dropzone">
          <p><Icon name="plus" size={21} /> Drop to add references</p>
        </div>
      )}

      {viewing && (
        <Modal label={viewing.originalName ?? "Reference viewer"} className="player"
          onClose={() => {
            if (clipOpen) closeClipEditor();
            else if (!document.fullscreenElement) void closeViewer();
          }}>
          <div className={`player__frame${clipOpen ? " player__frame--clipping" : ""}`} ref={viewerFrame}>
            <header className="player__header">
              <span className="player__kind"><Icon name={viewing.kind === "video" ? "video" : "image"} size={19} /></span>
              <div className="player__identity">
                <h2 title={viewing.originalName ?? viewing.hash}>{viewing.originalName ?? viewing.hash.slice(0, 12)}</h2>
                <div className="player__details">
                  {viewing.width > 0 && viewing.height > 0 && <span>{viewing.width} × {viewing.height}</span>}
                  <span>{viewing.clipSourceAssetId !== null ? "Virtual clip" : viewing.state === "linked" ? "Linked reference" : viewing.ext.toUpperCase()}</span>
                  {viewing.sourceUrl && <button type="button" className="player__source" onClick={() => void openUrl(viewing.sourceUrl!)}>
                    {sourceLabel(viewing.sourceUrl) ?? "Source"} <Icon name="external" size={13} />
                  </button>}
                </div>
              </div>
              {viewerIndex >= 0 && <span className="player__index" aria-label={`Reference ${viewerIndex + 1} of ${referenceCount}`}>
                {viewerIndex + 1} <span>/</span> {referenceCount}
              </span>}
              <button type="button" className="iconButton player__fullscreen" onClick={() => void toggleViewerFullscreen()}
                aria-label={viewerFullscreen ? "Exit full screen" : "View full screen"}
                title={viewerFullscreen ? "Exit full screen" : "Full screen"}>
                <Icon name={viewerFullscreen ? "fullscreenExit" : "fullscreen"} />
              </button>
              <button type="button" className="iconButton" data-autofocus aria-label="Close viewer" title="Close viewer (Esc)" onClick={() => void closeViewer()}>
                <Icon name="close" size={21} />
              </button>
            </header>

            <div className="player__stage">
              {referenceCount > 1 && !clipOpen && (
                <button type="button" className="player__nav player__nav--previous" aria-label="Previous reference"
                  title="Previous reference (Left arrow)" onClick={() => stepViewer(-1)}><Icon name="left" size={22} /></button>
              )}
              <div className="player__display">
                {viewing.localPath && !viewing.sourceAvailable ? (
                  <div className="player__fallback">
                    <img className="player__poster" src={thumbUrl(viewing)} alt="" />
                    <strong>Original file unavailable</strong>
                    <p>Connect the drive it’s on, or point Burrow to its new location.</p>
                    <button type="button" className="button button--primary" disabled={locatingFile} onClick={() => void locateOriginal(viewing)}>
                      <Icon name="folder" size={16} /> {locatingFile ? "Locating…" : "Locate file"}
                    </button>
                  </div>
                ) : viewing.kind === "image" ? (
                  <img className="player__image" src={viewing.state === "local" ? blobUrl(viewing) : thumbUrl(viewing)} alt={viewing.originalName ?? "Reference"} />
                ) : isPlayableInline(viewing) && !playbackFailed && playbackUrl(viewing, videoQualityUrl) ? (
                    <video
                      // X links use Burrow's range-aware protocol; other links stream
                      // from their host and local videos play off disk.
                      crossOrigin={viewing.state === "linked" ? "anonymous" : undefined}
                    src={adaptiveVimeo(viewing) ? undefined : playbackUrl(viewing, videoQualityUrl) ?? undefined}
                      ref={viewerVideo}
                      poster={thumbUrl(viewing)}
                      controls
                      autoPlay
                      onLoadedMetadata={(event) => {
                        const video = event.currentTarget;
                        const duration = Number.isFinite(video.duration)
                          ? Math.round(video.duration * 1000)
                          : (viewing.durationMs ?? 0);
                        const start = viewing.clipStartMs ?? 0;
                        const end = viewing.clipEndMs ?? duration;
                        setViewerDurationMs(duration);
                        setViewerPositionMs(start);
                        setClipStartMs(start);
                        setClipEndMs(end);
                        if (start > 0 && Math.abs(video.currentTime * 1000 - start) > 5) {
                          video.currentTime = start / 1000;
                        }
                      }}
                      onLoadedData={(event) => watchVideoFrames(event.currentTarget)}
                      onTimeUpdate={(event) => {
                        const video = event.currentTarget;
                        const position = Math.round(video.currentTime * 1000);
                        setViewerPositionMs(position);
                        const rangeStart = viewing.clipStartMs ?? (clipPreviewing ? clipStartMs : null);
                        const rangeEnd = viewing.clipEndMs ?? (clipPreviewing ? clipEndMs : null);
                        if (rangeStart !== null && position < rangeStart - 5) {
                          video.currentTime = rangeStart / 1000;
                        } else if (rangeEnd !== null && position >= rangeEnd - 5) {
                          video.pause();
                          const finalPosition = Math.max(
                            rangeStart ?? 0,
                            rangeEnd - Math.max(10, Math.round(frameDurationSeconds.current * 1000)),
                          );
                          video.currentTime = finalPosition / 1000;
                          setViewerPositionMs(finalPosition);
                          setClipPreviewing(false);
                        }
                      }}
                      onPlay={(event) => {
                        const video = event.currentTarget;
                        const rangeStart = viewing.clipStartMs ?? (clipPreviewing ? clipStartMs : 0);
                        const rangeEnd = viewing.clipEndMs ?? (clipPreviewing ? clipEndMs : null);
                        if (rangeEnd !== null && video.currentTime * 1000 >= rangeEnd - 5) {
                          video.currentTime = rangeStart / 1000;
                        }
                      }}
                      onError={() => setPlaybackFailed(true)}
                    />
                ) : (
                  <div className="player__fallback">
                    <img className="player__poster" src={thumbUrl(viewing)} alt="" />
                    <strong>{viewing.state === "linked" ? "Video couldn’t stream" : "Video can’t play in Burrow"}</strong>
                    <p>{viewing.state === "linked" ? "The source may be unavailable. Try opening the original post." : "Open the original in your default video player."}</p>
                    {viewing.state === "linked" && viewing.sourceUrl ? (
                      <button type="button" className="button" onClick={() => void openUrl(viewing.sourceUrl!)}>
                        Open source <Icon name="external" size={15} />
                      </button>
                    ) : viewing.state === "local" ? (
                      <button type="button" className="button" onClick={() => void (viewing.localPath ? openLocalSource(viewing.id) : openPath(viewing.blobPath)).catch((e) => setError(String(e)))}>
                        Open in default player <Icon name="external" size={15} />
                      </button>
                    ) : null}
                  </div>
                )}
              </div>
              {referenceCount > 1 && !clipOpen && (
                <button type="button" className="player__nav player__nav--next" aria-label="Next reference"
                  title="Next reference (Right arrow)" onClick={() => stepViewer(1)}><Icon name="right" size={22} /></button>
              )}
            </div>

            {(error || viewerMessage || (notice?.downloaded !== undefined && notice.failed.length > 0)) && (
              <div className={`player__message${error || !viewerMessage ? " player__message--error" : ""}`} role={error ? "alert" : "status"}>
                <Icon name={error || !viewerMessage ? "warning" : "check"} size={17} />
                <span>{error ?? viewerMessage ?? notice?.failed[0]?.reason}</span>
                <button type="button" className="iconButton" aria-label="Dismiss viewer message" onClick={() => {
                  setError(null); setViewerMessage(null);
                  if (notice?.downloaded !== undefined && notice.failed.length) setNotice(null);
                }}><Icon name="close" size={15} /></button>
              </div>
            )}

            {clipOpen && viewing.kind === "video" && viewing.sourceAvailable !== false && (
              <section className="player__clipEditor" aria-label="Clip editor">
                <div className="clip__heading">
                  <div><h3>{viewing.state === "linked" ? "Trim linked video" : "Trim video"}</h3>
                    <span>Clip length <strong>{formatFrameTime(clipEndMs - clipStartMs)}</strong></span></div>
                  <button type="button" className="button button--quiet" onClick={closeClipEditor}><Icon name="left" size={16} /> Back to viewer</button>
                </div>
                <div className="clip__body">
                  <div className="clip__range">
                    <label htmlFor="clip-in">In <output>{formatFrameTime(clipStartMs)}</output></label>
                    <input id="clip-in" type="range" min={0} max={Math.max(0, clipEndMs - 10)} step={1} value={clipStartMs}
                      aria-valuetext={formatFrameTime(clipStartMs)} onChange={(event) => {
                        setClipPreviewing(false); setClipStartMs(Number(event.target.value));
                      }} />
                    <button type="button" className="button button--quiet" aria-label="Set in point at playhead" onClick={() => {
                      setClipPreviewing(false); setClipStartMs(Math.max(0, Math.min(viewerPositionMs, clipEndMs - 10)));
                    }}>Use playhead</button>
                    <button type="button" className="button" aria-label="Set in point to start of video" onClick={() => { setClipPreviewing(false); setClipStartMs(0); }}>Start</button>
                  </div>
                  <div className="clip__range">
                    <label htmlFor="clip-out">Out <output>{formatFrameTime(clipEndMs)}</output></label>
                    <input id="clip-out" type="range" min={Math.min(viewerDurationMs, clipStartMs + 10)} max={viewerDurationMs} step={1} value={clipEndMs}
                      aria-valuetext={formatFrameTime(clipEndMs)} onChange={(event) => {
                        setClipPreviewing(false); setClipEndMs(Number(event.target.value));
                      }} />
                    <button type="button" className="button button--quiet" aria-label="Set out point at playhead" onClick={() => {
                      setClipPreviewing(false); setClipEndMs(Math.min(viewerDurationMs, Math.max(viewerPositionMs, clipStartMs + 10)));
                    }}>Use playhead</button>
                    <button type="button" className="button" aria-label="Set out point to end of video" onClick={() => {
                      setClipPreviewing(false); setClipEndMs(viewerDurationMs);
                    }}>End</button>
                  </div>
                  <div className="clip__options">
                    <label className="field"><span>Clip name <small>(optional)</small></span>
                      <input type="text" value={clipName} maxLength={160} onChange={(event) => setClipName(event.target.value)} placeholder="Name this clip" />
                    </label>
                    {viewing.state === "local" && (
                      <label className="field"><span>Cut mode</span>
                        <select value={clipPrecise ? "precise" : "fast"} onChange={(event) => setClipPrecise(event.target.value === "precise")}>
                          <option value="precise">Precise cut</option><option value="fast">Fast cut (nearest keyframe)</option>
                        </select>
                      </label>
                    )}
                  </div>
                </div>
                <div className="clip__footer">
                  {viewing.state === "linked" && <span>Plays from the original source.</span>}
                  <button type="button" className="button" disabled={creatingClip || clipEndMs <= clipStartMs}
                    onClick={() => {
                      const video = viewerVideo.current;
                      if (!video) return;
                      setClipPreviewing(true);
                      video.currentTime = clipStartMs / 1000;
                      void video.play().catch(() => setClipPreviewing(false));
                    }}><Icon name="play" size={15} /> Preview range</button>
                  <button type="button" className="button button--primary" disabled={creatingClip || clipEndMs <= clipStartMs}
                    onClick={() => void saveVideoClip()}>
                    {creatingClip ? viewing.state === "linked" ? "Saving…" : "Rendering…" : viewing.state === "linked" ? "Save virtual clip" : "Render MP4"}
                  </button>
                </div>
              </section>
            )}

            <footer className="player__toolbar">
              {viewing.kind === "video" && isPlayableInline(viewing) && !playbackFailed &&
                (!viewing.localPath || viewing.sourceAvailable) && (
                <div className="player__tools">
                  <span className="player__time" aria-label="Current playhead position">{formatFrameTime(viewerPositionMs)}</span>
                  <div className="player__frames" role="group" aria-label="Frame stepping">
                    <button type="button" className="iconButton" onClick={() => scrubFrame(-1)} aria-label="Previous frame" aria-keyshortcuts="W" title="Previous frame (W)">
                      <Icon name="frameBack" size={17} />
                    </button>
                    <button type="button" className="iconButton" onClick={() => scrubFrame(1)} aria-label="Next frame" aria-keyshortcuts="E" title="Next frame (E)">
                      <Icon name="frameNext" size={17} />
                    </button>
                  </div>
                  <button type="button" className="button button--quiet" disabled={capturingFrame} onClick={() => void takeVideoSnapshot()}
                    aria-keyshortcuts="Shift+S" aria-label="Snapshot" title="Save current frame (Shift + S)">
                    <Icon name="camera" size={17} /><span>{capturingFrame ? "Saving…" : "Snapshot"}</span>
                  </button>
                  {viewing.clipSourceAssetId === null && !clipOpen && (
                    <button type="button" className="button button--quiet" onClick={openClipEditor} title="Choose the part of the video to keep">
                      <Icon name="scissors" size={17} /> Clip
                    </button>
                  )}
                </div>
              )}
              <div className="player__tools player__tools--end">
                <button type="button" className="button button--quiet" disabled={openboardBusy} onClick={() => void showOpenboard([viewing.id])}
                  title="Add this reference to an Openboard board"><Icon name="external" size={16} /> Openboard</button>
                {adaptiveVimeo(viewing) && vimeoLevels.length > 0 && (
                  <select className="player__quality" aria-label="Vimeo streaming quality" value={vimeoLevel}
                    onChange={(event) => {
                      const level = Number(event.target.value);
                      setVimeoLevel(level);
                      if (vimeoPlayer.current) {
                        vimeoPlayer.current.autoLevelCapping = level < 0
                          ? Math.max(0, vimeoPlayer.current.levels.reduce((last, item, index) => item.height <= 720 ? index : last, -1)) : -1;
                        vimeoPlayer.current.currentLevel = level;
                      }
                    }}>
                    <option value={-1}>Auto (up to 720p)</option>
                    {vimeoLevels.map((level) => <option value={level.index} key={level.index}>{level.label}</option>)}
                  </select>
                )}
                {viewing.kind === "video" && viewing.state === "linked" && sourceLabel(viewing.sourceUrl) === "X" && (
                  <select className="player__quality" value={videoQualityUrl ?? ""} disabled={qualitiesLoading || videoQualities.length === 0}
                    onChange={(event) => { setPlaybackFailed(false); setVideoQualityUrl(event.target.value || null); }}
                    aria-label="Streaming quality" title={qualityError ?? "Change streaming quality"}>
                    {videoQualities.length ? videoQualities.map((quality) => <option value={quality.url} key={quality.url}>{quality.label}</option>)
                      : <option value="">{qualitiesLoading ? "Loading quality…" : "Auto quality"}</option>}
                  </select>
                )}
                {viewing.state === "linked" && viewing.clipSourceAssetId === null && (
                  <button type="button" className="button button--quiet" disabled={downloading.size > 0}
                    title={isMusicSource(viewing.sourceUrl) ? "Save cover artwork" : "Save for offline use"}
                    onClick={() => void downloadAndPlay(viewing)}>
                    <Icon name="download" size={17} /> {downloading.has(viewing.id) ? "Downloading…" : isMusicSource(viewing.sourceUrl) ? "Save artwork" : "Download"}
                  </button>
                )}
                {viewing.localPath && viewing.sourceAvailable && (
                  <button type="button" className="iconButton" disabled={locatingFile} aria-label="Locate original file"
                    title={`Locate original: ${originalPathLabel(viewing.localPath)}`} onClick={() => void locateOriginal(viewing)}>
                    <Icon name="folder" size={17} />
                  </button>
                )}
                <button type="button" className="iconButton iconButton--danger" aria-label="Delete reference" title="Delete reference"
                  onClick={() => { viewerVideo.current?.pause(); requestDelete([viewing], true); }}>
                  <Icon name="trash" size={17} />
                </button>
              </div>
            </footer>
          </div>
        </Modal>
      )}

      {openboardTargets !== null && (
        <Modal label={openboardTargets.length ? "Send to Openboard" : "Openboard connection"} onClose={() => setOpenboardTargets(null)}>
          <DialogHeader title={openboardTargets.length ? "Send to Openboard" : "Openboard connection"}
            description={openboardTargets.length ? `Add ${openboardTargets.length} selected reference${openboardTargets.length === 1 ? "" : "s"} to a board on this computer.` : "Connect once, then send references from the viewer or a selection."}
            onClose={() => setOpenboardTargets(null)} />
          <div className="dialog__form">
            {!openboardConnection && openboardBusy ? <p className="fieldHint" role="status">Checking Openboard…</p>
            : !openboardConnection?.connected ? (
              <form className="openboardForm" onSubmit={(event) => { event.preventDefault(); void connectOpenboard(); }}>
                <p className="fieldHint">{openboardConnection?.detail ?? "Open Openboard, choose Connect Burrow in its sidebar, and generate a connection code."}</p>
                <label className="field"><span>Connection code</span><input value={openboardCode} data-autofocus
                  onChange={(event) => setOpenboardCode(event.target.value)} spellCheck={false} autoComplete="off" maxLength={24}
                  placeholder="Paste the code from Openboard" disabled={openboardBusy} /></label>
                <details className="formDetails"><summary>Connection settings</summary>
                  <label className="field"><span>Local Openboard port</span>
                    <input type="number" value={openboardPort} min={1} max={65535}
                      onChange={(event) => setOpenboardPort(Number(event.target.value))} disabled={openboardBusy} /></label>
                </details>
                <button type="submit" className="button button--primary" disabled={openboardBusy || !/^[a-f0-9]{24}$/i.test(openboardCode.trim()) || openboardPort < 1 || openboardPort > 65535}>
                  {openboardBusy ? "Connecting…" : "Connect"}
                </button>
              </form>
            ) : (
              <>
                <p className="fieldHint"><Icon name="check" size={14} /> Connected to Openboard on this computer.</p>
                {openboardTargets.length > 0 && (
                  <>
                    <label className="field"><span>Destination board</span>
                      <select value={openboardChoice} onChange={(event) => setOpenboardChoice(event.target.value)} disabled={openboardBusy}>
                        {openboardList.length ? openboardList.map((board) => <option value={board.id} key={board.id}>{board.title}</option>)
                          : <option value="">Create a board in Openboard first</option>}
                      </select>
                    </label>
                    <label className="openboardCopy"><input type="checkbox" checked={openboardCopy}
                      onChange={(event) => setOpenboardCopy(event.target.checked)} disabled={openboardBusy} />
                      <span><strong>Keep independent copies of local files</strong><small>Off uses the existing file. If you delete it from Burrow, Openboard may need it relinked.</small></span>
                    </label>
                    <p className="fieldHint">Online references stay as source links. Virtual clip ranges travel with them; X and Instagram’s embedded posts may still show the full video.</p>
                  </>
                )}
              </>
            )}
            {openboardError && <p className="inlineError" role="alert">{openboardError}</p>}
            {openboardMessage && <p className="fieldHint" role="status">{openboardMessage}</p>}
            <div className="dialog__actions">
              {openboardConnection?.connected && <button type="button" className="button button--dangerText dialog__secondary" disabled={openboardBusy}
                onClick={async () => {
                  setOpenboardBusy(true); setOpenboardError(null);
                  try { await disconnectOpenboard(); setOpenboardConnection(null); setOpenboardList([]); }
                  catch(e) { setOpenboardError(String(e)); } finally { setOpenboardBusy(false); }
                }}>Disconnect</button>}
              <button type="button" className="button" onClick={() => setOpenboardTargets(null)}>{openboardBusy ? "Keep browsing" : "Close"}</button>
              {openboardConnection?.connected && openboardTargets.length > 0 && <button type="button" className="button button--primary"
                disabled={openboardBusy || !openboardChoice || openboardTargets.length > 100} onClick={() => void sendOpenboard()}>
                {openboardBusy ? "Sending…" : "Send to board"}
              </button>}
            </div>
            {openboardTargets.length > 100 && <p className="inlineError">Send up to 100 references at a time.</p>}
          </div>
        </Modal>
      )}

      {confirmation && (
        <Modal label={confirmation.title} onClose={() => setConfirmation(null)}>
          <DialogHeader title={confirmation.title} description={confirmation.detail} onClose={() => setConfirmation(null)} />
          {confirmation.extra && <p className="dialog__bodyText">{confirmation.extra}</p>}
          <div className="dialog__actions dialog__actions--standalone">
            <button type="button" className="button" data-autofocus onClick={() => setConfirmation(null)}>Cancel</button>
            <button type="button" className={`button ${confirmation.danger ? "button--danger" : "button--primary"}`} onClick={() => void runConfirmation()}>
              {confirmation.action}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
