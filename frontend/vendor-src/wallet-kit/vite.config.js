// Builds the Stellar Wallets Kit into one UMD file the page loads from /vendor/wallet-kit
// (scripts/vendor-frontend.sh runs this at image build time, from package-lock.json).
import { defineConfig } from 'vite';
import { nodePolyfills } from 'vite-plugin-node-polyfills';

export default defineConfig({
  plugins: [
    // Polyfills for Node built-ins some wallet libraries import ('fs', Buffer).
    nodePolyfills({
      include: ['fs'],
      globals: {
        Buffer: true,
      },
    }),
  ],
  build: {
    lib: {
      entry: 'main.js',
      name: 'MyWalletKit', // the global the page uses
      fileName: 'wallet-kit-bundle',
      formats: ['umd'],
    },
    // A source map for the third-party notices (scripts/bundle-notices.cjs), without a
    // sourceMappingURL comment, so the bundle itself is unchanged by it.
    sourcemap: 'hidden',
    rollupOptions: {
      // The page loads the Stellar SDK separately (/vendor/stellar-sdk) as the global StellarSdk.
      external: ['@stellar/stellar-sdk'],
      output: {
        globals: {
          '@stellar/stellar-sdk': 'StellarSdk',
        },
      },
    },
  },
});
