/** The lock screen asks for what the open account has: switching accounts must not leave the PIN field behind. */

import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { Status } from '../src/shared/protocol';

vi.mock('../src/popup/api', () => ({}));
vi.mock('../src/popup/lib', () => ({ errorText: String }));
vi.mock('../src/shared/i18n', () => ({ t: (text: string) => text }));

import { LockView } from '../src/popup/views/Lock';

it('asks for the master password once the account has no PIN', () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const host = document.createElement('div');
  const root = createRoot(host);
  const show = (pinSet: boolean) =>
    act(() =>
      root.render(
        <LockView
          compact
          status={
            {
              email: 'nyu@example.com',
              server: 'example.com',
              pinSet,
              accounts: [],
            } as unknown as Status
          }
          onDone={() => undefined}
        />,
      ),
    );
  const label = () => host.querySelector('label.field > span')?.textContent;
  show(true);
  expect(label()).toBe('PIN');
  show(false);
  expect(label()).toBe('Master-Passwort');
  act(() => root.unmount());
});
