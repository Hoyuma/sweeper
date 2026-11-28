import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import en from "./locales/en.json";
import ja from "./locales/ja.json";

// UI 文言はすべてキー経由（CLAUDE.md）。英語は下地のみ（訳の無いキーは日本語にフォールバック）。
export const resources = { ja: { translation: ja }, en: { translation: en } } as const;

void i18n.use(initReactI18next).init({
  resources,
  lng: "ja",
  fallbackLng: "ja",
  interpolation: { escapeValue: false },
});

export default i18n;
