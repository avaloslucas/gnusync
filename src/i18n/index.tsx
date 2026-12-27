import { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { AppLanguage } from "../types/gnusync";
import { es, type TranslationKey } from "./es";
import { en } from "./en";

const STORAGE_KEY = "gnusync_lang";

const DICTIONARIES: Record<AppLanguage, Record<TranslationKey, string>> = {
  es,
  en,
};

function readInitialLanguage(): AppLanguage {
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === "es" || saved === "en") return saved;
  } catch {
    // ignore storage errors
  }
  return "es";
}

function translate(
  lang: AppLanguage,
  key: TranslationKey,
  vars?: Record<string, string | number>
): string {
  const dict = DICTIONARIES[lang] ?? es;
  const template = dict[key] ?? es[key] ?? key;
  if (!vars) return template;
  return template.replace(/\{(\w+)\}/g, (match, k) =>
    Object.prototype.hasOwnProperty.call(vars, k) ? String(vars[k]) : match
  );
}

interface I18nContextValue {
  lang: AppLanguage;
  locale: string;
  setLangLocal: (lang: AppLanguage) => void;
  t: (key: TranslationKey, vars?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nContextValue>({
  lang: "es",
  locale: "es-AR",
  setLangLocal: () => {},
  t: (key, vars) => translate("es", key, vars),
});

export function I18nProvider({ children }: { children: React.ReactNode }) {
  const [lang, setLangState] = useState<AppLanguage>(readInitialLanguage);

  const setLangLocal = useCallback((next: AppLanguage) => {
    setLangState(next);
    try {
      window.localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // ignore storage errors
    }
  }, []);

  useEffect(() => {
    document.documentElement.lang = lang;
  }, [lang]);

  const t = useCallback(
    (key: TranslationKey, vars?: Record<string, string | number>) => translate(lang, key, vars),
    [lang]
  );

  const value = useMemo<I18nContextValue>(
    () => ({
      lang,
      locale: lang === "en" ? "en-US" : "es-AR",
      setLangLocal,
      t,
    }),
    [lang, setLangLocal, t]
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n() {
  return useContext(I18nContext);
}

export type { TranslationKey };
