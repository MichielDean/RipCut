// flat config: only the e2e harness gets the no-undef gate; the frontend
// build has its own tooling outside this file's scope.
export default [
  {
    files: ['scripts/e2e/**/*.mjs', 'scripts/e2e/**/*.js'],
    languageOptions: {
      sourceType: 'module',
      parserOptions: { ecmaVersion: 'latest', sourceType: 'module' },
      globals: {
        console: 'readonly',
        process: 'readonly',
        Buffer: 'readonly',
        setTimeout: 'readonly',
        clearTimeout: 'readonly',
        setInterval: 'readonly',
        clearInterval: 'readonly',
      },
    },
    rules: {
      'no-undef': 'error',
    },
  },
];
