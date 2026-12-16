// Runs inside conventional-changelog-action before its release commit: the
// version modules are already bumped, so heal the lock to match.
const { execFileSync } = require('child_process');

module.exports.preCommit = function ({ version }) {
  execFileSync('cargo', ['update', '-p', 'ripcut'], {
    cwd: 'src-tauri',
    stdio: 'inherit',
  });
  console.log(`Cargo.lock healed for ${version}`);
};
