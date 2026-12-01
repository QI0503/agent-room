import eslint from '@eslint/js';
import tseslint from 'typescript-eslint';

export default tseslint.config(
  {
    ignores: [
      // 本机工具目录，可能包含完整检出的 git worktree。
      '.claude/**',
      '.local/**',
      'artifacts/**',
      'coverage/**',
      '**/dist/**',
      'node_modules/**',
      'packages/protocol-types/src/generated.ts',
      'target/**',
    ],
  },
  {
    ...eslint.configs.recommended,
    files: ['**/*.{js,mjs,cjs}'],
    languageOptions: {
      globals: {
        process: 'readonly',
      },
    },
  },
  {
    // iOS 外壳注入页面的脚本（apps/ios，specs/ios-app/design.md）：在 WKWebView 的页面里跑，
    // 三个占位符由外壳在加载前换掉。
    files: ['apps/ios/**/*.js'],
    languageOptions: {
      globals: {
        __AGENT_ROOM_DEBUG__: 'readonly',
        __AGENT_ROOM_PERMISSION__: 'readonly',
        __AGENT_ROOM_VERSION__: 'readonly',
        console: 'readonly',
        document: 'readonly',
        DOMException: 'readonly',
        Event: 'readonly',
        EventTarget: 'readonly',
        FileReader: 'readonly',
        getComputedStyle: 'readonly',
        location: 'readonly',
        navigator: 'readonly',
        queueMicrotask: 'readonly',
        requestAnimationFrame: 'readonly',
        URL: 'readonly',
        window: 'readonly',
      },
    },
  },
  {
    files: ['**/*.{ts,tsx}'],
    extends: [
      eslint.configs.recommended,
      ...tseslint.configs.strictTypeChecked,
      ...tseslint.configs.stylisticTypeChecked,
    ],
    languageOptions: {
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
    rules: {
      '@typescript-eslint/consistent-type-definitions': ['error', 'type'],
      '@typescript-eslint/no-explicit-any': 'error',
      '@typescript-eslint/no-unnecessary-condition': 'error',
    },
  },
);
