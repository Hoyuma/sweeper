import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import globals from "globals";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist", "src-tauri", "node_modules"] },
  {
    files: ["**/*.{ts,tsx}"],
    extends: [js.configs.recommended, ...tseslint.configs.strict],
    languageOptions: {
      ecmaVersion: 2022,
      globals: globals.browser,
    },
    plugins: { "react-hooks": reactHooks },
    rules: {
      ...reactHooks.configs.recommended.rules,
      // ファイル操作は Rust 側だけ。画面から fs プラグイン等を使わない（PLAN.md「アーキテクチャ」）
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              group: ["@tauri-apps/plugin-fs", "@tauri-apps/plugin-shell"],
              message: "画面からファイルシステムやシェルに直接触らない。Rust の command を使う",
            },
          ],
        },
      ],
    },
  },
);
