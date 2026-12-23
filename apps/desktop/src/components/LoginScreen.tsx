import { Button, Icon, ICONS, NyuScene, PasswordInput, Segmented } from '@uwusuite/design';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import {
  login,
  loginCancel,
  loginNewDevice,
  loginSendEmail,
  loginSso,
  loginSsoPassword,
  loginTwoFactor,
  failure,
  type LoginStep,
  type ServerKind,
  type Status,
  type TwoFactorMethod,
} from '../lib/api';
import { errorText } from '../lib/errors';
import { N_, t, useLanguage } from '../lib/i18n';
import { isMobile } from '../lib/platform';
import { updateSettings, useSettings } from '../lib/settings';

type Props = {
  /** Logging in again after the session expired: server and email are known. */
  again?: Status | null;
  /** A second account, next to the ones already on this device. */
  adding?: boolean;
  onDone: (status: Status) => void;
  onCancel?: () => void;
};

/** What the code screens call: the app's own login, or the move dialog's. */
export type CodeActions<S extends { step: string }> = {
  twoFactor: (provider: number, code: string, remember: boolean) => Promise<S>;
  newDevice: (code: string) => Promise<S>;
  sendEmail: () => Promise<void>;
  /** Offer "remember this device" (not for a login that is never kept). */
  remember: boolean;
};

const APP_LOGIN: CodeActions<LoginStep> = {
  twoFactor: loginTwoFactor,
  newDevice: loginNewDevice,
  sendEmail: loginSendEmail,
  remember: true,
};

const METHOD_LABEL: Record<TwoFactorMethod['kind'], string> = {
  authenticator: N_('Authenticator-App'),
  email: N_('E-Mail'),
  yubikey: 'YubiKey OTP',
  duo: 'Duo',
  webauthn: 'Passkey / FIDO2',
  u2f: 'FIDO U2F',
  other: '?',
};

/**
 * The first screen: which server, which account. Then, if the account wants
 * it, the two-step code. The master password is turned into the master key
 * and its hash right in Rust; only the hash goes to the server.
 */
export function LoginScreen({ again, adding, onDone, onCancel }: Props) {
  useLanguage();
  const settings = useSettings();
  const [kind, setKind] = useState<ServerKind>(again?.serverKind ?? settings.lastServerKind);
  const [url, setUrl] = useState(again?.serverUrl ?? (adding ? '' : settings.lastServerUrl));
  const [email, setEmail] = useState(again?.email ?? (adding ? '' : settings.lastEmail));
  const [password, setPassword] = useState('');
  const [step, setStep] = useState<LoginStep | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** Waiting for the browser of an SSO login to come back. */
  const [ssoWaiting, setSsoWaiting] = useState(false);
  /**
   * Counts login flows: going back or cancelling starts a new one, and an
   * answer that comes in for an older one (a cancelled SSO wait, a password
   * step left with "Zurück") is dropped.
   */
  const flow = useRef(0);
  // SSO goes through the system browser and back to this computer: self-hosted, not on phones.
  const ssoOffered = kind === 'self-hosted' && !isMobile();

  const finish = (next: LoginStep) => {
    setPassword('');
    if (next.step === 'done') {
      updateSettings({
        lastServerKind: kind,
        lastServerUrl: url.trim(),
        lastEmail: step?.step === 'sso-password' ? step.email : email.trim(),
      });
      onDone(next.status);
      return;
    }
    setStep(next);
  };

  /** `finish` for the current flow only. */
  const finishFlow = (id: number) => (next: LoginStep) => {
    if (flow.current === id) finish(next);
  };

  const startSso = async () => {
    setError(null);
    if (!url.trim()) {
      setError(t('Bitte gib die Adresse deines Servers ein.'));
      return;
    }
    const id = ++flow.current;
    setSsoWaiting(true);
    try {
      finishFlow(id)(
        await loginSso({ kind: 'self-hosted', url: url.trim() }, email.trim() || null),
      );
    } catch (e) {
      if (flow.current === id && failure(e).kind !== 'cancelled') setError(errorText(e));
    } finally {
      if (flow.current === id) setSsoWaiting(false);
    }
  };

  const cancelSso = () => {
    flow.current++;
    void loginCancel();
    setSsoWaiting(false);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setBusy(t('Nyu leitet deinen Schlüssel ab …'));
    try {
      finish(
        await login(
          kind === 'self-hosted' ? { kind, url: url.trim() } : { kind },
          email.trim(),
          password,
        ),
      );
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(null);
    }
  };

  const back = () => {
    flow.current++;
    void loginCancel();
    setStep(null);
    setError(null);
  };

  const serverOptions: { value: ServerKind; label: string }[] = [
    { value: 'self-hosted', label: t('Selbst gehostet') },
    { value: 'bitwarden-us', label: 'bitwarden.com' },
    { value: 'bitwarden-eu', label: 'bitwarden.eu' },
  ];

  return (
    <div className="welcome">
      <section className="welcome-art" aria-hidden>
        <NyuScene name={step ? 'keys' : 'welcome'} className="welcome-scene" />
        <p className="welcome-title">
          {again
            ? t('Einmal neu anmelden, bitte')
            : adding
              ? t('Noch ein Konto ✧')
              : t('Hallo! Ich bin Nyu ✧')}
        </p>
        <p className="welcome-text">
          {again
            ? t(
                'Der Server kennt die Sitzung dieses Geräts nicht mehr. Nach der Anmeldung geht es weiter wie vorher.',
              )
            : adding
              ? t(
                  'Privat und Arbeit nebeneinander: Jedes Konto behält seinen Server, seinen Tresor und sein eigenes Master-Passwort. Umgeschaltet wird unten links.',
                )
              : t(
                  'UwULock öffnet deinen Tresor von Vaultwarden oder Bitwarden. Dein Master-Passwort verlässt dieses Gerät nie – der Server bekommt nur einen Hash davon.',
                )}
        </p>
      </section>

      <section className="welcome-card">
        {!step && ssoWaiting && (
          <div className="form" aria-live="polite">
            <h1 className="card-title">{t('Anmeldung im Browser')}</h1>
            <p className="dialog-lead">
              {t(
                'Dein Browser hat sich geöffnet. Melde dich dort an – danach geht es hier von selbst weiter.',
              )}
            </p>
            <div className="form-actions">
              <span className="spacer" />
              <Button variant="ghost" onClick={cancelSso}>
                {t('Abbrechen')}
              </Button>
            </div>
          </div>
        )}

        {!step && !ssoWaiting && (
          <form className="form" onSubmit={submit} aria-busy={Boolean(busy)}>
            <h1 className="card-title">{t('Anmelden')}</h1>
            <div className="field">
              <span>{t('Server')}</span>
              {/* The package's Segmented has no `disabled`; the fieldset turns its buttons off. */}
              <fieldset className="contents" disabled={Boolean(busy) || Boolean(again)}>
                <Segmented
                  label={t('Server')}
                  value={kind}
                  onChange={setKind}
                  options={serverOptions}
                  className="w-full [&>button]:h-auto [&>button]:min-h-8 [&>button]:flex-auto [&>button]:px-2 [&>button]:py-1 [&>button]:whitespace-normal [&>button]:leading-tight [&>button:disabled]:opacity-55"
                />
              </fieldset>
            </div>
            {kind === 'self-hosted' && (
              <label className="field">
                <span>{t('Server-Adresse')}</span>
                <input
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://vault.example.org"
                  autoComplete="url"
                  spellCheck={false}
                  required
                  disabled={Boolean(busy) || Boolean(again)}
                />
                <small className="field-hint">
                  {t('Die Adresse, unter der du deinen Web-Tresor öffnest.')}
                </small>
              </label>
            )}
            <label className="field">
              <span>{t('E-Mail-Adresse')}</span>
              <input
                type="email"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                autoComplete="username"
                spellCheck={false}
                required
                disabled={Boolean(busy) || Boolean(again)}
              />
            </label>
            <label className="field">
              <span>{t('Master-Passwort')}</span>
              <PasswordInput
                className="password-input"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                autoFocus={Boolean(again || (email && (kind !== 'self-hosted' || url)))}
                disabled={Boolean(busy)}
                autoComplete="current-password"
              />
            </label>
            {error && (
              <p className="form-error" role="alert">
                {error}
              </p>
            )}
            <div className="form-actions">
              {onCancel && (
                <Button variant="ghost" onClick={onCancel} disabled={Boolean(busy)}>
                  {t('Abbrechen')}
                </Button>
              )}
              <span className="spacer" />
              <Button variant="primary" type="submit" disabled={Boolean(busy) || !password}>
                {busy ?? t('Anmelden')}
              </Button>
            </div>
            {ssoOffered && (
              <div className="form-actions">
                <span className="spacer" />
                <Button onClick={() => void startSso()} disabled={Boolean(busy)}>
                  {t('Mit SSO anmelden')}
                </Button>
              </div>
            )}
            <p className="welcome-beta">
              <Icon icon={ICONS.info} size="xs" className="mt-0.5 text-pink" />
              {t(
                'Beta: Ansehen, Suchen, Bearbeiten, Einmal-Codes und mehrere Konten. Anhänge und Sends kommen noch.',
              )}
            </p>
          </form>
        )}

        {step?.step === 'two-factor' && (
          <TwoFactor
            methods={step.methods}
            message={step.message}
            actions={APP_LOGIN}
            onBack={back}
            onDone={finish}
          />
        )}

        {step?.step === 'new-device' && (
          <NewDevice actions={APP_LOGIN} onBack={back} onDone={finish} />
        )}

        {step?.step === 'sso-password' && (
          <SsoPassword
            email={step.email}
            newAccount={step.newAccount}
            policy={step.policy}
            onBack={back}
            onDone={finishFlow(flow.current)}
            onRestart={(message) => {
              back();
              setError(message);
            }}
          />
        )}
      </section>
    </div>
  );
}

export function TwoFactor<S extends { step: string }>({
  methods,
  message,
  actions,
  onBack,
  onDone,
}: {
  methods: TwoFactorMethod[];
  message: string | null;
  actions: CodeActions<S>;
  onBack: () => void;
  onDone: (step: S) => void;
}) {
  useLanguage();
  const usable = methods.filter((m) => m.supported);
  const [provider, setProvider] = useState<number | null>(usable[0]?.provider ?? null);
  const [code, setCode] = useState('');
  const [remember, setRemember] = useState(true);
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const [error, setError] = useState<string | null>(message);
  const input = useRef<HTMLInputElement>(null);
  const method = usable.find((m) => m.provider === provider);

  useEffect(() => setError(message), [message]);
  useEffect(() => input.current?.focus(), [provider]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (provider === null) return;
    setBusy(true);
    setError(null);
    try {
      const next = await actions.twoFactor(provider, code, remember);
      if (next.step === 'two-factor') {
        setError(t('Der Code wurde nicht angenommen.'));
        setCode('');
      } else onDone(next);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const sendEmail = async () => {
    setError(null);
    try {
      await actions.sendEmail();
      setSent(true);
    } catch (e) {
      setError(errorText(e));
    }
  };

  if (!method) {
    return (
      <div className="form">
        <h1 className="card-title">{t('Zweistufige Anmeldung')}</h1>
        <p className="dialog-lead">
          {t(
            'Dein Konto verlangt eine Methode, die UwULock noch nicht kann ({methods}). Richte im Web-Tresor zusätzlich eine Authenticator-App oder E-Mail-Codes ein.',
            {
              methods: methods.map((m) => t(METHOD_LABEL[m.kind])).join(', '),
            },
          )}
        </p>
        <div className="form-actions">
          <Button onClick={onBack}>{t('Zurück')}</Button>
        </div>
      </div>
    );
  }

  return (
    <form className="form" onSubmit={submit}>
      <h1 className="card-title">{t('Zweistufige Anmeldung')}</h1>
      {usable.length > 1 && (
        <Segmented
          label={t('Methode')}
          value={String(provider)}
          onChange={(value) => {
            setProvider(Number(value));
            setCode('');
            setError(null);
          }}
          options={usable.map((m) => ({
            value: String(m.provider),
            label: t(METHOD_LABEL[m.kind]),
          }))}
          className="w-full [&>button]:h-auto [&>button]:min-h-8 [&>button]:flex-auto [&>button]:px-2 [&>button]:py-1 [&>button]:leading-tight"
        />
      )}
      <p className="dialog-lead">
        {method.kind === 'authenticator' &&
          t('Gib den sechsstelligen Code aus deiner Authenticator-App ein.')}
        {method.kind === 'email' &&
          (sent
            ? t('Der Code ist unterwegs an {email}.', {
                email: method.hint ?? t('deine E-Mail-Adresse'),
              })
            : t('Lass dir einen Code an {email} schicken und gib ihn hier ein.', {
                email: method.hint ?? t('deine E-Mail-Adresse'),
              }))}
        {method.kind === 'yubikey' && t('Stecke deinen YubiKey ein und tippe ihn an.')}
      </p>
      {methods.some((m) => !m.supported) && (
        <p className="field-hint">
          {t('Noch nicht unterstützt: {methods}.', {
            methods: methods
              .filter((m) => !m.supported)
              .map((m) => t(METHOD_LABEL[m.kind]))
              .join(', '),
          })}
        </p>
      )}
      <label className="field">
        <span>{t('Code')}</span>
        <input
          ref={input}
          className="code-input"
          value={code}
          onChange={(e) => setCode(e.target.value)}
          inputMode={method.kind === 'yubikey' ? 'text' : 'numeric'}
          autoComplete="one-time-code"
          spellCheck={false}
          required
          disabled={busy}
        />
      </label>
      {actions.remember && (
        <label className="check">
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => setRemember(e.target.checked)}
          />
          <span>{t('Auf diesem Gerät merken')}</span>
        </label>
      )}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="form-actions">
        <Button variant="ghost" onClick={onBack} disabled={busy}>
          {t('Zurück')}
        </Button>
        <span className="spacer" />
        {method.kind === 'email' && (
          <Button onClick={() => void sendEmail()} disabled={busy}>
            {sent ? t('Nochmal senden') : t('Code senden')}
          </Button>
        )}
        <Button variant="primary" type="submit" disabled={busy || !code.trim()}>
          {busy ? t('Prüft …') : t('Weiter')}
        </Button>
      </div>
    </form>
  );
}

export function NewDevice<S extends { step: string }>({
  actions,
  onBack,
  onDone,
}: {
  actions: CodeActions<S>;
  onBack: () => void;
  onDone: (step: S) => void;
}) {
  useLanguage();
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <form
      className="form"
      onSubmit={async (event) => {
        event.preventDefault();
        setBusy(true);
        setError(null);
        try {
          const next = await actions.newDevice(code);
          if (next.step === 'new-device') setError(t('Der Code wurde nicht angenommen.'));
          else onDone(next);
        } catch (e) {
          setError(errorText(e));
        } finally {
          setBusy(false);
        }
      }}
    >
      <h1 className="card-title">{t('Neues Gerät bestätigen')}</h1>
      <p className="dialog-lead">
        {t('Bitwarden kennt dieses Gerät noch nicht und hat dir einen Code per E-Mail geschickt.')}
      </p>
      <label className="field">
        <span>{t('Code aus der E-Mail')}</span>
        <input
          className="code-input"
          value={code}
          onChange={(e) => setCode(e.target.value)}
          autoComplete="one-time-code"
          autoFocus
          required
          disabled={busy}
        />
      </label>
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="form-actions">
        <Button variant="ghost" onClick={onBack} disabled={busy}>
          {t('Zurück')}
        </Button>
        <span className="spacer" />
        <Button variant="primary" type="submit" disabled={busy || !code.trim()}>
          {busy ? t('Prüft …') : t('Weiter')}
        </Button>
      </div>
    </form>
  );
}

/** The shortest first master password (as in uwulock-bitwarden's `sso::MIN_PASSWORD`). */
const MIN_NEW_PASSWORD = 12;

/** zxcvbn's scores, as the server's "minimum complexity" names them. */
const STRENGTH_NAMES = ['', N_('schwach'), N_('mittel'), N_('stark'), N_('sehr stark')];

/**
 * After an SSO login: SSO only said who it is. The master password opens the
 * vault — or, for an account that came through SSO and has no vault yet, is
 * chosen now; the keys are made here and only the hash goes to the server.
 */
function SsoPassword({
  email,
  newAccount,
  policy,
  onBack,
  onDone,
  onRestart,
}: {
  email: string;
  newAccount: boolean;
  policy: { minLength: number; minComplexity: number };
  onBack: () => void;
  onDone: (step: LoginStep) => void;
  /** The login has to start over; the message says why. */
  onRestart: (message: string) => void;
}) {
  useLanguage();
  const [password, setPassword] = useState('');
  const [repeat, setRepeat] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const minLength = Math.max(MIN_NEW_PASSWORD, policy.minLength);
  const minComplexity = Math.min(4, Math.max(0, policy.minComplexity));
  const tooShort = newAccount && [...password].length < minLength;
  const mismatch = newAccount && repeat !== '' && repeat !== password;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (newAccount && (tooShort || repeat !== password)) return;
    setBusy(true);
    setError(null);
    try {
      onDone(await loginSsoPassword(password));
    } catch (e) {
      if (failure(e).kind === 'sso-restart') {
        onRestart(errorText(e));
        return;
      }
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="form" onSubmit={submit} aria-busy={busy}>
      <h1 className="card-title">
        {newAccount ? t('Master-Passwort festlegen') : t('Master-Passwort')}
      </h1>
      <p className="dialog-lead">
        {newAccount
          ? t(
              'Angemeldet als {email}. Wähle jetzt dein Master-Passwort: Es öffnet deinen Tresor und verlässt dieses Gerät nie. Niemand kann es zurücksetzen – auch nicht der Server.',
              { email },
            )
          : t('Angemeldet als {email}. Dein Master-Passwort öffnet den Tresor.', { email })}
      </p>
      <label className="field">
        <span>{t('Master-Passwort')}</span>
        <PasswordInput
          className="password-input"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          autoFocus
          disabled={busy}
          autoComplete={newAccount ? 'new-password' : 'current-password'}
        />
        {newAccount && (
          <small className="field-hint">
            {minComplexity > 0
              ? t(
                  'Mindestens {count} Zeichen und nicht leicht zu erraten: Dein Server verlangt die Stärke „{strength}“ ({level} von 4).',
                  {
                    count: minLength,
                    strength: t(STRENGTH_NAMES[minComplexity] ?? ''),
                    level: minComplexity,
                  },
                )
              : t('Mindestens {count} Zeichen.', { count: minLength })}
          </small>
        )}
      </label>
      {newAccount && (
        <label className="field">
          <span>{t('Master-Passwort wiederholen')}</span>
          <PasswordInput
            className="password-input"
            value={repeat}
            onChange={(e) => setRepeat(e.target.value)}
            disabled={busy}
            autoComplete="new-password"
          />
          {mismatch && (
            <small className="field-hint">{t('Die Passwörter sind verschieden.')}</small>
          )}
        </label>
      )}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="form-actions">
        <Button variant="ghost" onClick={onBack} disabled={busy}>
          {t('Zurück')}
        </Button>
        <span className="spacer" />
        <Button
          variant="primary"
          type="submit"
          disabled={busy || !password || (newAccount && (tooShort || repeat !== password))}
        >
          {busy ? t('Nyu leitet deinen Schlüssel ab …') : t('Weiter')}
        </Button>
      </div>
    </form>
  );
}
