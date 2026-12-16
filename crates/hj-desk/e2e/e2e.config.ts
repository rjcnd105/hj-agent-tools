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
      app: {
        appPath: 'build/HjDesk.app',
        // The desktop engine strips custom env vars. Only the toolbar Fetch uses this delay.
        launchArguments: ['--demo', '-HJDeskDemoActionDelay', process.env.HJ_DESK_DEMO_ACTION_DELAY ?? '8000'],
      },
    },
  ],
} satisfies E2EConfig;
