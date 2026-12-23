import { loadNyuPoses } from '@uwusuite/design';
import React from 'react';
import ReactDOM from 'react-dom/client';
import './index.css';
import { ext } from '../shared/browser';
import { App } from './App';
import { loadSettings, PackageLabels } from './lib';

// A port that lives as long as the popup: "lock when the popup closes" listens for its end.
if (!new URLSearchParams(location.search).has('window')) ext.runtime.connect({ name: 'popup' });

// Nyu's painted poses, copied into /nyu/ by the release build (private Nyu repo, the nyu-assets
// action); without them the popup simply shows no Nyu.
void loadNyuPoses('/nyu/', { app: 'schloss' });

void loadSettings()
  .catch(() => undefined)
  .finally(() => {
    ReactDOM.createRoot(document.getElementById('root')!).render(
      <React.StrictMode>
        <PackageLabels>
          <App />
        </PackageLabels>
      </React.StrictMode>,
    );
  });
