import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import ja from "./locales/ja.json";

// UI 文言はすべてキー経由（CLAUDE.md）。英語は後から locales/en.json を足す。
export const resources = { ja: { translation: ja } } as const;

void i18n.use(initReactI18next).init({
  resources,
  lng: "ja",
  fallbackLng: "ja",
  interpolation: { escapeValue: false },
});

export default i18n;
