export type SyncMode =
  | "bidirectional"
  | "upload_mirror"
  | "upload_backup"
  | "download_mirror";

export type ThemeMode = "system" | "light" | "dark";

export type AppLanguage = "es" | "en";

export type PairRuntimeStatus =
  | "idle"
  | "queued"
  | "syncing"
  | "paused"
  | "paused_timed"
  | "paused_context"
  | "awaiting_approval"
  | "needs_resync"
  | "error"
  | "offline";

export type PauseDurationOption =
  | "minutes30"
  | "hour1"
  | "until_tomorrow"
  | "indefinite";

export interface AccountConfig {
  remote_name: string;
  email: string | null;
  display_name: string | null;
  using_custom_oauth: boolean;
  client_id_preview: string | null;
  keyring_backed: boolean;
  connected_at: string;
}

export type BackupScheduleKind = "weekly" | "monthly";

export type BackupRetentionUnit = "days" | "weeks" | "months";

export interface PairBackupConfig {
  enabled: boolean;
  remote_path: string;
  schedule_kind: BackupScheduleKind;
  interval_value: number;
  retention_value: number | null;
  retention_unit: BackupRetentionUnit;
  max_drive_quota_percent: number | null;
  last_backup_at: string | null;
  last_backup_status: string | null;
}

export interface SyncPair {
  id: string;
  name: string;
  local_path: string;
  remote_path: string;
  mode: SyncMode;
  enabled: boolean;
  paused: boolean;
  protect_deletes: boolean;
  excludes: string[];
  last_sync_at: string | null;
  last_known_file_count: number;
  last_known_dev_id: number | null;
  filters_hash: string | null;
  initialized: boolean;
  skipped_gdocs_count: number;
  skipped_excluded_count: number;
  backup?: PairBackupConfig | null;
}

export interface GlobalSettings {
  autostart: boolean;
  theme: ThemeMode;
  language: AppLanguage;
  ui_scale: number;
  bandwidth_limit: string | null;
  drive_chunk_size: string;
  transfers: number;
  checkers: number;
  remote_poll_secs: number;
  fallback_sync_mins: number;
  max_delete_count: number;
  max_delete_percent: number;
  trash_retention_days: number;
  pause_on_metered: boolean;
  pause_on_low_battery: boolean;
  low_battery_threshold: number;
  notify_on_conflicts: boolean;
  global_excludes: string[];
}

interface AppConfig {
  account: AccountConfig | null;
  pairs: SyncPair[];
  settings: GlobalSettings;
}

interface TransferItem {
  name: string;
  size: number;
  bytes: number;
  percentage: number;
  speed: number;
  eta: number | null;
}

export interface SyncStats {
  bytes: number;
  total_bytes: number;
  speed: number;
  eta: number | null;
  transfers: number;
  total_transfers: number;
  deletes: number;
  renames: number;
  errors: number;
  transferring: TransferItem[];
}

interface DryRunChange {
  action: string;
  side: "local" | "remote" | "unknown";
  path: string;
}

export interface PreSyncSummary {
  pair_id: string;
  creates: number;
  updates: number;
  deletes: number;
  renames: number;
  gdocs_skipped: number;
  excluded_local_count: number;
  changes: DryRunChange[];
}

export interface PendingSafetyApproval {
  pair_id: string;
  pair_name: string;
  reason: string;
  delete_count: number;
  total_known_files: number;
  delete_percent: number;
  deletes: DryRunChange[];
  is_circuit_breaker?: boolean;
  is_mount_change?: boolean;
  created_at: string;
}

type ErrorCode =
  | "auth_expired"
  | "rate_limited"
  | "drive_quota_exceeded"
  | "local_disk_full"
  | "network_offline"
  | "permission_denied"
  | "bisync_needs_resync"
  | "bisync_lock_stale"
  | "config_decrypt_failed"
  | "unknown";

export type RecoveryAction =
  | "retry_sync"
  | "force_resync"
  | "reconnect_oauth"
  | "upgrade_custom_oauth"
  | "open_drive_web"
  | "open_local_folder";

export interface StructuredError {
  code: ErrorCode;
  title: string;
  message: string;
  technical_detail: string | null;
  actions: RecoveryAction[];
  retryable: boolean;
  occurred_at: string;
}

export interface PairRuntimeState {
  pair_id: string;
  status: PairRuntimeStatus;
  status_message: string | null;
  last_error?: StructuredError | null;
  pending_approval: PendingSafetyApproval | null;
  watched_dirs: number;
  watcher_warning: string | null;
  backup_running?: boolean;
}

interface SystemContextState {
  tray_supported: boolean;
  on_metered_network: boolean;
  on_battery: boolean;
  battery_percentage: number | null;
  sleeping: boolean;
}

export interface ActivityEntry {
  id: string;
  pair_id: string;
  pair_name: string;
  action: string;
  file_path: string;
  size_bytes: number;
  status: string;
  message: string | null;
  created_at: string;
}

export interface ConflictRecord {
  id: string;
  pair_id: string;
  pair_name: string;
  original_rel_path: string;
  conflict_rel_path: string;
  local_path: string;
  conflict_path: string;
  detected_at: string;
  resolved: boolean;
}

export interface ConflictPreview {
  conflict: ConflictRecord;
  local_exists: boolean;
  local_size: number;
  local_modified: string | null;
  local_text_preview: string | null;
  conflict_exists: boolean;
  conflict_size: number;
  conflict_modified: string | null;
  conflict_text_preview: string | null;
  is_image: boolean;
}

export interface TrashItem {
  id: string;
  pair_id: string;
  pair_name: string;
  original_local_path: string;
  backup_path: string;
  size_bytes: number;
  moved_at: string;
  restored: boolean;
}

interface PairSyncMeta {
  last_sync_at: string | null;
  skipped_gdocs_count: number;
  skipped_excluded_count: number;
  last_backup_at?: string | null;
  last_backup_status?: string | null;
}

export interface ExcludedItemInfo {
  rel_path: string;
  is_dir: boolean;
  rule: string;
  source: string;
}

export interface UpdateInfo {
  current_version: string;
  latest_version: string;
  update_available: boolean;
  release_name: string;
  release_notes: string;
  release_url: string;
  published_at: string | null;
  asset_name: string | null;
  download_url: string | null;
  asset_size: number | null;
  checksum_url: string | null;
  can_auto_update: boolean;
}

export interface UpdateProgress {
  stage: "downloading" | "verifying" | "installing" | "restarting" | string;
  downloaded_bytes: number;
  total_bytes: number;
  percentage: number;
  message: string;
}

export interface GlobalSyncSnapshot {
  language?: AppLanguage;
  global_paused: boolean;
  paused_until: string | null;
  context_paused_reason: string | null;
  context_override_active: boolean;
  context: SystemContextState;
  auth_expired: boolean;
  pair_states: Record<string, PairRuntimeState>;
  pair_meta?: Record<string, PairSyncMeta>;
  unresolved_conflicts: number;
  recent_activity: ActivityEntry[];
}

export interface SecretBackendInfo {
  keyring_available: boolean;
  encrypted_config_enabled: boolean;
  warning: string | null;
}

export interface AppImageIntegrationStatus {
  running_as_appimage: boolean;
  current_binary_path: string;
  appimage_setup_available: boolean;
  installed: boolean;
  installed_appimage_path: string | null;
  desktop_entry_path: string | null;
  autostart_enabled: boolean;
}

export interface UninstallDataPathInfo {
  path: string;
  size_bytes: number;
}

export interface ExistingRcloneRemote {
  name: string;
  has_custom_oauth: boolean;
  client_id_preview: string | null;
  has_token: boolean;
}

export interface GcloudStatus {
  installed: boolean;
  authenticated_account: string | null;
}

export interface OAuthClientCredentials {
  client_id: string;
  client_secret: string;
  project_id: string | null;
  source_file: string | null;
}

interface DriveQuota {
  total: number | null;
  used: number | null;
  trashed: number | null;
  free: number | null;
}

export interface DriveProfile {
  email: string | null;
  display_name: string | null;
  photo_link: string | null;
  quota: DriveQuota;
}

export interface RemoteDirEntry {
  name: string;
  path: string;
  id: string | null;
}

export interface FileSyncExplanation {
  file_path: string;
  will_sync: boolean;
  reason: string;
  matched_rule: string | null;
}

export interface BootstrapPayload {
  config: AppConfig;
  snapshot: GlobalSyncSnapshot;
  secrets_info: SecretBackendInfo;
  integration: AppImageIntegrationStatus;
  existing_rclone_remotes: ExistingRcloneRemote[];
  gcloud: GcloudStatus;
}

export function getSyncModeOptions(lang: AppLanguage = "es"): ReadonlyArray<{
  mode: SyncMode;
  title: string;
  desc: string;
}> {
  if (lang === "en") {
    return [
      {
        mode: "bidirectional",
        title: "Bidirectional (iCloud-style)",
        desc: "Changes on PC and Drive mirror both ways. Safe initial merge.",
      },
      {
        mode: "upload_mirror",
        title: "Local → Drive (Mirror)",
        desc: "Drive matches your local folder exactly (deletions go to Drive Trash).",
      },
      {
        mode: "upload_backup",
        title: "Local → Drive (Backup only)",
        desc: "Uploads new and modified files; never deletes files in Drive.",
      },
      {
        mode: "download_mirror",
        title: "Drive → Local (Mirror)",
        desc: "Keeps your PC as an exact copy of Google Drive.",
      },
    ];
  }
  return [
    {
      mode: "bidirectional",
      title: "Bidireccional (Estilo iCloud)",
      desc: "Cambios en PC y Drive se reflejan en ambos lados. Fusión inicial segura.",
    },
    {
      mode: "upload_mirror",
      title: "Local → Drive (Espejo)",
      desc: "Drive replica exactamente tu carpeta local (borrados van a Papelera de Drive).",
    },
    {
      mode: "upload_backup",
      title: "Local → Drive (Solo respaldo)",
      desc: "Sube nuevos y editados; nunca borra archivos en Drive.",
    },
    {
      mode: "download_mirror",
      title: "Drive → Local (Espejo)",
      desc: "Mantiene tu PC como copia exacta de Google Drive.",
    },
  ];
}

export function formatBytes(bytes: number | null | undefined): string {
  if (!bytes || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const val = bytes / Math.pow(1024, idx);
  return `${val >= 10 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
}

export function formatSpeed(bytesPerSec: number): string {
  if (!bytesPerSec || bytesPerSec <= 0) return "0 KB/s";
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatEta(seconds: number | null | undefined): string | null {
  if (seconds == null || !Number.isFinite(seconds) || seconds <= 0) return null;
  const s = Math.round(seconds);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  const remS = s % 60;
  if (m < 60) return remS > 0 ? `${m} m ${remS} s` : `${m} m`;
  const h = Math.floor(m / 60);
  const remM = m % 60;
  return remM > 0 ? `${h} h ${remM} m` : `${h} h`;
}

export function formatRelativeTime(
  iso: string | null | undefined,
  lang: AppLanguage = "es"
): string {
  if (!iso) return lang === "en" ? "Never" : "Nunca";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "—";
  const diffSec = Math.floor((Date.now() - date.getTime()) / 1000);
  if (lang === "en") {
    if (diffSec < 10) return "just now";
    if (diffSec < 60) return `${diffSec}s ago`;
    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return `${diffMin}m ago`;
    const diffHr = Math.floor(diffMin / 60);
    if (diffHr < 24) return `${diffHr}h ago`;
    const diffDays = Math.floor(diffHr / 24);
    return `${diffDays}d ago`;
  }
  if (diffSec < 10) return "ahora mismo";
  if (diffSec < 60) return `hace ${diffSec} s`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `hace ${diffMin} min`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `hace ${diffHr} h`;
  const diffDays = Math.floor(diffHr / 24);
  return `hace ${diffDays} d`;
}

export function formatCountdown(
  isoUntil: string | null | undefined,
  lang: AppLanguage = "es"
): string | null {
  if (!isoUntil) return null;
  const target = new Date(isoUntil).getTime();
  if (Number.isNaN(target)) return null;
  const diffMin = Math.max(1, Math.ceil((target - Date.now()) / 60000));
  const prefix = lang === "en" ? "resumes in" : "reanuda en";
  if (diffMin < 60) return `${prefix} ${diffMin} min`;
  const hrs = Math.floor(diffMin / 60);
  const mins = diffMin % 60;
  return mins > 0 ? `${prefix} ${hrs} h ${mins} min` : `${prefix} ${hrs} h`;
}

export function syncModeLabel(mode: SyncMode, lang: AppLanguage = "es"): string {
  if (lang === "en") {
    switch (mode) {
      case "bidirectional":
        return "Bidirectional";
      case "upload_mirror":
        return "Local → Drive (Mirror)";
      case "upload_backup":
        return "Local → Drive (Backup)";
      case "download_mirror":
        return "Drive → Local (Mirror)";
    }
  }
  switch (mode) {
    case "bidirectional":
      return "Bidireccional";
    case "upload_mirror":
      return "Local → Drive (Espejo)";
    case "upload_backup":
      return "Local → Drive (Respaldo)";
    case "download_mirror":
      return "Drive → Local (Espejo)";
  }
}
