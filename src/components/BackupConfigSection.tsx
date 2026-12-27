import { useState } from "react";
import { Archive, ChevronDown, ChevronUp, FolderSearch } from "lucide-react";
import {
  formatBytes,
  formatRelativeTime,
  type BackupRetentionUnit,
  type BackupScheduleKind,
  type PairBackupConfig,
} from "../types/gnusync";
import { useI18n } from "../i18n";
import { DriveFolderPicker } from "./DriveFolderPicker";

export function defaultBackupConfig(suggestedFolderName?: string): PairBackupConfig {
  const cleanName = suggestedFolderName?.trim().replace(/^\/+|\/+$/g, "");
  return {
    enabled: false,
    remote_path: cleanName ? `Backups/${cleanName}` : "",
    schedule_kind: "weekly",
    interval_value: 1,
    retention_value: 3,
    retention_unit: "months",
    max_drive_quota_percent: null,
    last_backup_at: null,
    last_backup_status: null,
  };
}

interface BackupConfigSectionProps {
  value: PairBackupConfig;
  onChange: (next: PairBackupConfig) => void;
  driveQuotaTotal?: number | null;
}

export function BackupConfigSection({
  value,
  onChange,
  driveQuotaTotal,
}: BackupConfigSectionProps) {
  const { lang, t } = useI18n();
  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickerPath, setPickerPath] = useState(value.remote_path);

  const patch = (partial: Partial<PairBackupConfig>) => {
    onChange({ ...value, ...partial });
  };

  const ageEnabled = value.retention_value !== null;
  const quotaEnabled = value.max_drive_quota_percent !== null;

  const quotaEstimateBytes =
    quotaEnabled &&
    value.max_drive_quota_percent &&
    driveQuotaTotal &&
    driveQuotaTotal > 0
      ? Math.floor((driveQuotaTotal * value.max_drive_quota_percent) / 100)
      : null;

  return (
    <div className="rounded-xl border border-indigo-500/25 bg-indigo-500/[0.05] p-3.5 space-y-3">
      <label className="flex items-start gap-2.5 cursor-pointer">
        <input
          type="checkbox"
          checked={value.enabled}
          onChange={(e) => patch({ enabled: e.target.checked })}
          className="mt-0.5 rounded accent-indigo-600"
        />
        <div className="text-xs min-w-0 flex-1">
          <span className="font-semibold flex items-center gap-1.5 text-indigo-800 dark:text-indigo-300">
            <Archive className="w-3.5 h-3.5 shrink-0" />
            {t("backup.toggle_title")}
          </span>
          <p className="text-[0.6875rem] text-black/60 dark:text-white/60 mt-0.5">
            {t("backup.toggle_desc")}
          </p>
        </div>
      </label>

      {value.enabled && (
        <div className="space-y-3 pt-1 border-t border-indigo-500/15">
          {/* Destino en Google Drive */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <label className="text-xs font-medium">{t("backup.dest_label")}</label>
              <button
                type="button"
                onClick={() => {
                  setPickerOpen((prev) => {
                    const next = !prev;
                    if (next) setPickerPath(value.remote_path);
                    return next;
                  });
                }}
                className="inline-flex items-center gap-1 text-[0.6875rem] font-medium text-[#007AFF] hover:underline cursor-pointer"
              >
                <FolderSearch className="w-3.5 h-3.5" />
                {pickerOpen ? t("backup.hide_picker") : t("backup.browse_or_create")}
                {pickerOpen ? (
                  <ChevronUp className="w-3 h-3" />
                ) : (
                  <ChevronDown className="w-3 h-3" />
                )}
              </button>
            </div>

            <div className="flex items-center gap-2">
              <span className="text-xs font-mono text-black/55 dark:text-white/55 shrink-0">
                Drive:/
              </span>
              <input
                value={value.remote_path}
                onChange={(e) =>
                  patch({ remote_path: e.target.value.replace(/^\/+/, "") })
                }
                onBlur={() => {
                  if (pickerOpen) setPickerPath(value.remote_path);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && pickerOpen) {
                    e.preventDefault();
                    setPickerPath(value.remote_path);
                  }
                }}
                placeholder={t("backup.dest_placeholder")}
                className="icloud-input font-mono text-xs"
              />
            </div>

            {!value.remote_path.trim() && (
              <p className="text-[0.6875rem] text-amber-700 dark:text-amber-300">
                {t("backup.dest_required_hint")}
              </p>
            )}

            {pickerOpen && (
              <div className="pt-1">
                <DriveFolderPicker
                  value={pickerPath}
                  onChange={(p) => {
                    setPickerPath(p);
                    patch({ remote_path: p });
                  }}
                  compact
                />
              </div>
            )}
          </div>

          {/* Frecuencia */}
          <div className="space-y-1.5">
            <label className="block text-xs font-medium">{t("backup.schedule_label")}</label>
            <div className="flex flex-wrap items-center gap-2">
              <select
                value={value.schedule_kind}
                onChange={(e) => {
                  const nextKind = e.target.value as BackupScheduleKind;
                  const maxVal = nextKind === "weekly" ? 52 : 24;
                  patch({
                    schedule_kind: nextKind,
                    interval_value: Math.min(Math.max(1, value.interval_value), maxVal),
                  });
                }}
                aria-label={t("backup.schedule_label")}
                className="icloud-input text-xs w-auto min-w-[9.5rem]"
              >
                <option value="weekly">{t("backup.schedule_weekly")}</option>
                <option value="monthly">{t("backup.schedule_monthly")}</option>
              </select>

              <span className="text-xs text-black/65 dark:text-white/65">
                {t("backup.every_prefix")}
              </span>

              <input
                type="number"
                min={1}
                max={value.schedule_kind === "weekly" ? 52 : 24}
                value={value.interval_value}
                onChange={(e) => {
                  const n = parseInt(e.target.value, 10);
                  const maxVal = value.schedule_kind === "weekly" ? 52 : 24;
                  patch({
                    interval_value: Number.isFinite(n) ? Math.min(Math.max(1, n), maxVal) : 1,
                  });
                }}
                className="icloud-input text-xs w-20 text-center"
              />

              <span className="text-xs text-black/65 dark:text-white/65">
                {value.schedule_kind === "weekly"
                  ? value.interval_value === 1
                    ? t("backup.unit_week_one")
                    : t("backup.unit_week_many")
                  : value.interval_value === 1
                  ? t("backup.unit_month_one")
                  : t("backup.unit_month_many")}
              </span>
            </div>
          </div>

          {/* Borrado automático opcional */}
          <div className="space-y-2 pt-1 border-t border-indigo-500/15">
            <p className="text-xs font-medium">{t("backup.auto_delete_title")}</p>

            {/* Por antigüedad */}
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <label className="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  checked={ageEnabled}
                  onChange={(e) =>
                    patch({
                      retention_value: e.target.checked ? value.retention_value ?? 3 : null,
                    })
                  }
                  className="rounded accent-indigo-600"
                />
                <span>{t("backup.delete_by_age")}</span>
              </label>

              {ageEnabled && (
                <>
                  <input
                    type="number"
                    min={1}
                    max={
                      value.retention_unit === "days"
                        ? 3650
                        : value.retention_unit === "weeks"
                        ? 520
                        : 120
                    }
                    value={value.retention_value ?? 3}
                    onChange={(e) => {
                      const n = parseInt(e.target.value, 10);
                      patch({
                        retention_value: Number.isFinite(n) ? Math.max(1, n) : 1,
                      });
                    }}
                    className="icloud-input text-xs w-20 text-center"
                  />
                  <select
                    value={value.retention_unit}
                    onChange={(e) =>
                      patch({ retention_unit: e.target.value as BackupRetentionUnit })
                    }
                    aria-label={t("backup.delete_by_age")}
                    className="icloud-input text-xs w-auto"
                  >
                    <option value="days">{t("backup.unit_days")}</option>
                    <option value="weeks">{t("backup.unit_weeks")}</option>
                    <option value="months">{t("backup.unit_months")}</option>
                  </select>
                </>
              )}
            </div>

            {/* Por porcentaje del espacio total de Google Drive */}
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <label className="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  checked={quotaEnabled}
                  onChange={(e) =>
                    patch({
                      max_drive_quota_percent: e.target.checked
                        ? value.max_drive_quota_percent ?? 15
                        : null,
                    })
                  }
                  className="rounded accent-indigo-600"
                />
                <span>{t("backup.delete_by_quota")}</span>
              </label>

              {quotaEnabled && (
                <>
                  <input
                    type="number"
                    min={1}
                    max={80}
                    value={value.max_drive_quota_percent ?? 15}
                    onChange={(e) => {
                      const n = parseInt(e.target.value, 10);
                      patch({
                        max_drive_quota_percent: Number.isFinite(n)
                          ? Math.min(Math.max(1, n), 80)
                          : 10,
                      });
                    }}
                    className="icloud-input text-xs w-20 text-center"
                  />
                  <span className="text-black/65 dark:text-white/65">
                    {t("backup.quota_percent_suffix")}
                  </span>
                  {quotaEstimateBytes !== null && (
                    <span className="text-[0.6875rem] text-indigo-700 dark:text-indigo-300">
                      (≈ {formatBytes(quotaEstimateBytes)})
                    </span>
                  )}
                </>
              )}
            </div>

            <p className="text-[0.6875rem] text-black/55 dark:text-white/55">
              {t("backup.safety_note")}
            </p>
          </div>

          {value.last_backup_at && (
            <p className="text-[0.6875rem] text-black/55 dark:text-white/55">
              {t("backup.last_run", {
                time: formatRelativeTime(value.last_backup_at, lang),
              })}
              {value.last_backup_status ? ` · ${value.last_backup_status}` : ""}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
