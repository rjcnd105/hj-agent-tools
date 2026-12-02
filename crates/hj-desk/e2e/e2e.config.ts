import type { E2EConfig } from 'e2e';
import { desktop } from '@e2e-dev/desktop';

// The demo runs on canned services and a sandbox of local repositories, so a
// test can press anything. `bundle.sh` builds build/HjDesk.app first.
// The npm scripts set E2E_TELEMETRY_DISABLED=1: e2e has no config key for it.
export default {
  targets: [
    {
      name: 'mac',
      engine: desktop(),
      app: { appPath: 'build/HjDesk.app', launchArguments: ['--demo'] },
    },
  ],
} satisfies E2EConfig;
