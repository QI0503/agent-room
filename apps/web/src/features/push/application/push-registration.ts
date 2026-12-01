import {
  consolePushDebugLog,
  type NativePushBridge,
  type PushDebugLog,
  type PushDevice,
  type PushGateway,
  type PushRegistrationControl,
} from '../domain/push';

/** 退出登录时删登记最多等这么久，退出从不被它挡住。 */
export const SIGN_OUT_REMOVAL_TIMEOUT_MS = 1_500;
/** 控制面一时答不上（连不上、5xx、429）时，过一会再试，最多再试这么几次。 */
export const REGISTRATION_RETRY_DELAYS_MS: readonly number[] = [30_000, 120_000];

export type PushRegistrationDependencies = {
  readonly gateway: Pick<PushGateway, 'config' | 'putDevice'>;
  /**
   * 退出登录时删登记用的：退出时登录范围里的请求已经被中止了（`SessionRequestScope`），
   * 这一个要用不在登录范围里的 fetch，登录 Cookie 这时还在。
   */
  readonly removal: Pick<PushGateway, 'removeDevice'>;
  /** 不在 iOS 应用里（或外壳不认 `push`）是 null，整个什么都不做。 */
  readonly native: NativePushBridge | null;
  readonly debug?: PushDebugLog;
  readonly signOutTimeoutMs?: number;
  readonly retryDelaysMs?: readonly number[];
};

type Attempt = 'done' | 'retry';

/**
 * 在 iOS 应用里登记这台手机（specs/ios-app/push.md“登记”）：登录好、`GET /push/config` 说开着时经外壳
 * 要推送（`push.register`），外壳回了令牌就 `PUT /push/devices/{installationId}`。令牌变了
 * （`agentroom:push-changed`）、登录的账户变了重新登记；同一个账户、同一份令牌一次登录只登记一次。
 * 退出登录以前尽力 `DELETE` 掉这台手机，最多等一小会。出了错只写调试日志，从不抛给界面。
 */
export class PushRegistration implements PushRegistrationControl {
  readonly #gateway: PushRegistrationDependencies['gateway'];
  readonly #removal: PushRegistrationDependencies['removal'];
  readonly #native: NativePushBridge | null;
  readonly #debug: PushDebugLog;
  readonly #signOutTimeoutMs: number;
  readonly #retryDelaysMs: readonly number[];
  #account: string | null = null;
  /** 每次重新开始加一；跑到一半发现变了就停下，不再 PUT。 */
  #generation = 0;
  /** 这次登录里登记成功的那一份（账户和外壳回的全部），一样的不再 PUT。 */
  #registered: string | null = null;
  /** 外壳回过的这次安装的编号；退出登录时照它删。 */
  #installationId: string | null = null;
  #running: Promise<void> | null = null;
  #retry: ReturnType<typeof globalThis.setTimeout> | null = null;

  constructor({
    gateway,
    removal,
    native,
    debug = consolePushDebugLog,
    signOutTimeoutMs = SIGN_OUT_REMOVAL_TIMEOUT_MS,
    retryDelaysMs = REGISTRATION_RETRY_DELAYS_MS,
  }: PushRegistrationDependencies) {
    this.#gateway = gateway;
    this.#removal = removal;
    this.#native = native;
    this.#debug = debug;
    this.#signOutTimeoutMs = signOutTimeoutMs;
    this.#retryDelaysMs = retryDelaysMs;
  }

  setAccount(account: string | null): void {
    if (account === this.#account) return;
    this.#account = account;
    this.#registered = null;
    this.#restart();
  }

  watchChanges(): () => void {
    return (
      this.#native?.onChanged(() => {
        this.#restart();
      }) ?? noop
    );
  }

  async beforeSignOut(): Promise<void> {
    if (this.#native === null) return;
    const pending = this.#running;
    // 还在登记的不再 PUT；正在 PUT 的等它完了再删。之后再登录（哪怕是同一个账户）从头登记。
    this.#generation += 1;
    this.#clearRetry();
    this.#account = null;
    this.#registered = null;
    const controller = new AbortController();
    const timeout = globalThis.setTimeout(() => {
      controller.abort();
    }, this.#signOutTimeoutMs);
    try {
      if (pending !== null) await Promise.race([pending, whenAborted(controller.signal)]);
      const installationId = this.#installationId;
      if (installationId === null || controller.signal.aborted) return;
      const removed = await this.#removal.removeDevice(installationId, controller.signal);
      if (!removed.ok) this.#debug('device not removed', { code: removed.error.code });
    } catch {
      this.#debug('device not removed', { code: 'unexpected' });
    } finally {
      globalThis.clearTimeout(timeout);
    }
  }

  #restart(): void {
    this.#clearRetry();
    this.#generation += 1;
    if (this.#native === null || this.#account === null) return;
    this.#start(this.#generation, this.#account, 0);
  }

  #start(generation: number, account: string, tries: number): void {
    const run = this.#attempt(generation, account).then((outcome) => {
      if (outcome !== 'retry' || this.#generation !== generation) return;
      const delay = this.#retryDelaysMs[tries];
      if (delay === undefined) return;
      this.#retry = globalThis.setTimeout(() => {
        this.#retry = null;
        if (this.#generation === generation) this.#start(generation, account, tries + 1);
      }, delay);
    });
    this.#running = run;
    void run.finally(() => {
      if (this.#running === run) this.#running = null;
    });
  }

  async #attempt(generation: number, account: string): Promise<Attempt> {
    const native = this.#native;
    if (native === null) return 'done';
    try {
      const config = await this.#gateway.config();
      if (this.#generation !== generation) return 'done';
      if (!config.ok) {
        this.#debug('config unavailable', { code: config.error.code });
        return config.error.retryable ? 'retry' : 'done';
      }
      if (!config.value.available) return 'done';

      const reply = await native.register();
      if (!reply.ok) {
        this.#debug('shell did not register', { code: reply.error });
        return 'done';
      }
      if (reply.value.status !== 'ready') {
        this.#debug('shell did not register', { code: reply.value.status });
        return 'done';
      }
      const ready = reply.value;
      const installationId = ready.installationId;
      this.#installationId = installationId;
      const device: PushDevice = {
        platform: 'ios',
        appId: ready.appId,
        apnsEnvironment: ready.apnsEnvironment,
        apnsToken: ready.apnsToken,
        previewKey: ready.previewKey,
        locale: ready.locale,
        deviceName: ready.deviceName,
      };
      const key = JSON.stringify([account, installationId, device]);
      if (this.#generation !== generation || key === this.#registered) return 'done';

      const saved = await this.#gateway.putDevice(installationId, device);
      if (this.#generation !== generation) return 'done';
      if (saved.ok) {
        this.#registered = key;
        return 'done';
      }
      this.#debug('device not registered', { code: saved.error.code });
      return saved.error.retryable ? 'retry' : 'done';
    } catch {
      this.#debug('registration failed', { code: 'unexpected' });
      return 'done';
    }
  }

  #clearRetry(): void {
    if (this.#retry === null) return;
    globalThis.clearTimeout(this.#retry);
    this.#retry = null;
  }
}

function whenAborted(signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) {
      resolve();
      return;
    }
    signal.addEventListener(
      'abort',
      () => {
        resolve();
      },
      { once: true },
    );
  });
}

function noop(): void {
  return undefined;
}
