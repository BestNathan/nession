/**
 * Typed Chrome capability contracts (#5307 / #5309 / #5310).
 *
 * Every single one of the 27 Chrome Protocol Units (7 lifecycle + 20
 * automation/lease/stream/event) is re-exported directly from the Rust-owned
 * generated bindings under `web/src/generated/protocol/chrome/*`.
 */

export {
  PROTOCOL as ListProtocol,
  VERSION as ListVersion,
  WIRE as ListWire,
  type ChromeConnectionState,
  type ChromeDiagnostics,
  type ChromeInstanceView,
  type ChromeLifecycleState,
  type ChromeListRequestV1,
  type ChromeListResponseV1,
  type ChromeMode,
  type ChromeOperation,
  type ChromeOutcomeCode,
  type ChromeOwnership,
  type ChromePersistence,
  type ChromeRuntimeAvailability,
  type ChromeSharedTab,
  type ChromeTabAccess,
  type ChromeTabHandle,
  type ChromeTransport,
} from '@/generated/protocol/chrome/list/v1';

export {
  PROTOCOL as StatusProtocol,
  VERSION as StatusVersion,
  WIRE as StatusWire,
  type ChromeStatusRequestV1,
  type ChromeStatusResponseV1,
} from '@/generated/protocol/chrome/status/v1';

export {
  PROTOCOL as CreateProtocol,
  VERSION as CreateVersion,
  WIRE as CreateWire,
  type ChromeCreateRequestV1,
  type ChromeCreateResponseV1,
} from '@/generated/protocol/chrome/create/v1';

export {
  PROTOCOL as StartProtocol,
  VERSION as StartVersion,
  WIRE as StartWire,
  type ChromeStartRequestV1,
  type ChromeStartResponseV1,
} from '@/generated/protocol/chrome/start/v1';

export {
  PROTOCOL as StopProtocol,
  VERSION as StopVersion,
  WIRE as StopWire,
  type ChromeStopRequestV1,
  type ChromeStopResponseV1,
} from '@/generated/protocol/chrome/stop/v1';

export {
  PROTOCOL as DeleteProtocol,
  VERSION as DeleteVersion,
  WIRE as DeleteWire,
  type ChromeDeleteRequestV1,
  type ChromeDeleteResponseV1,
} from '@/generated/protocol/chrome/delete/v1';

export {
  PROTOCOL as DisconnectProtocol,
  VERSION as DisconnectVersion,
  WIRE as DisconnectWire,
  type ChromeDisconnectRequestV1,
  type ChromeDisconnectResponseV1,
} from '@/generated/protocol/chrome/disconnect/v1';

export {
  PROTOCOL as TabsProtocol,
  VERSION as TabsVersion,
  WIRE as TabsWire,
  type ChromeLeaseHolderKind,
  type ChromeLeaseView,
  type ChromeTabsRequestV1,
  type ChromeTabsResponseV1,
  type ChromeTabView,
  type ChromeViewportMetrics,
} from '@/generated/protocol/chrome/tabs/v1';

export {
  PROTOCOL as TabOpenProtocol,
  VERSION as TabOpenVersion,
  WIRE as TabOpenWire,
  type ChromeTabOpenRequestV1,
  type ChromeTabOpenResponseV1,
} from '@/generated/protocol/chrome/tab-open/v1';

export {
  PROTOCOL as TabCloseProtocol,
  VERSION as TabCloseVersion,
  WIRE as TabCloseWire,
  type ChromeTabCloseRequestV1,
  type ChromeTabCloseResponseV1,
} from '@/generated/protocol/chrome/tab-close/v1';

export {
  PROTOCOL as TabActivateProtocol,
  VERSION as TabActivateVersion,
  WIRE as TabActivateWire,
  type ChromeTabActivateRequestV1,
  type ChromeTabActivateResponseV1,
} from '@/generated/protocol/chrome/tab-activate/v1';

export {
  PROTOCOL as NavigateProtocol,
  VERSION as NavigateVersion,
  WIRE as NavigateWire,
  type ChromeActionReceipt,
  type ChromeNavigateRequestV1,
  type ChromeNavigateResponseV1,
} from '@/generated/protocol/chrome/navigate/v1';

export {
  PROTOCOL as ReloadProtocol,
  VERSION as ReloadVersion,
  WIRE as ReloadWire,
  type ChromeReloadRequestV1,
  type ChromeReloadResponseV1,
} from '@/generated/protocol/chrome/reload/v1';

export {
  PROTOCOL as BackProtocol,
  VERSION as BackVersion,
  WIRE as BackWire,
  type ChromeBackRequestV1,
  type ChromeBackResponseV1,
} from '@/generated/protocol/chrome/back/v1';

export {
  PROTOCOL as ForwardProtocol,
  VERSION as ForwardVersion,
  WIRE as ForwardWire,
  type ChromeForwardRequestV1,
  type ChromeForwardResponseV1,
} from '@/generated/protocol/chrome/forward/v1';

export {
  PROTOCOL as SnapshotProtocol,
  VERSION as SnapshotVersion,
  WIRE as SnapshotWire,
  type ChromeElementBounds,
  type ChromeSnapshotElement,
  type ChromeSnapshotRequestV1,
  type ChromeSnapshotResponseV1,
  type ChromeSnapshotView,
} from '@/generated/protocol/chrome/snapshot/v1';

export {
  PROTOCOL as ScreenshotProtocol,
  VERSION as ScreenshotVersion,
  WIRE as ScreenshotWire,
  type ChromeScreenshotRequestV1,
  type ChromeScreenshotResponseV1,
  type ChromeScreenshotView,
} from '@/generated/protocol/chrome/screenshot/v1';

export {
  PROTOCOL as ClickProtocol,
  VERSION as ClickVersion,
  WIRE as ClickWire,
  type ChromeActionTarget,
  type ChromeClickRequestV1,
  type ChromeClickResponseV1,
  type ChromeCoordinateTarget,
} from '@/generated/protocol/chrome/click/v1';

export {
  PROTOCOL as TypeProtocol,
  VERSION as TypeVersion,
  WIRE as TypeWire,
  type ChromeTypeRequestV1,
  type ChromeTypeResponseV1,
} from '@/generated/protocol/chrome/type/v1';

export {
  PROTOCOL as PressProtocol,
  VERSION as PressVersion,
  WIRE as PressWire,
  type ChromePressRequestV1,
  type ChromePressResponseV1,
} from '@/generated/protocol/chrome/press/v1';

export {
  PROTOCOL as ScrollProtocol,
  VERSION as ScrollVersion,
  WIRE as ScrollWire,
  type ChromeScrollRequestV1,
  type ChromeScrollResponseV1,
} from '@/generated/protocol/chrome/scroll/v1';

export {
  PROTOCOL as LeaseAcquireProtocol,
  VERSION as LeaseAcquireVersion,
  WIRE as LeaseAcquireWire,
  type ChromeLeaseAcquireRequestV1,
  type ChromeLeaseAcquireResponseV1,
} from '@/generated/protocol/chrome/lease-acquire/v1';

export {
  PROTOCOL as LeaseReleaseProtocol,
  VERSION as LeaseReleaseVersion,
  WIRE as LeaseReleaseWire,
  type ChromeLeaseReleaseRequestV1,
  type ChromeLeaseReleaseResponseV1,
} from '@/generated/protocol/chrome/lease-release/v1';

export {
  PROTOCOL as ViewSubscribeProtocol,
  VERSION as ViewSubscribeVersion,
  WIRE as ViewSubscribeWire,
  type ChromeViewFrame,
  type ChromeViewStreamMode,
  type ChromeViewSubscribeRequestV1,
  type ChromeViewSubscribeResponseV1,
} from '@/generated/protocol/chrome/view-subscribe/v1';

export {
  PROTOCOL as ViewUnsubscribeProtocol,
  VERSION as ViewUnsubscribeVersion,
  WIRE as ViewUnsubscribeWire,
  type ChromeViewUnsubscribeRequestV1,
  type ChromeViewUnsubscribeResponseV1,
} from '@/generated/protocol/chrome/view-unsubscribe/v1';

export {
  PROTOCOL as ViewFrameProtocol,
  VERSION as ViewFrameVersion,
  WIRE as ViewFrameWire,
  type ChromeViewFrameRequestV1,
  type ChromeViewFrameResponseV1,
} from '@/generated/protocol/chrome/view-frame/v1';

export {
  PROTOCOL as EventsProtocol,
  VERSION as EventsVersion,
  WIRE as EventsWire,
  type ChromeEvent,
  type ChromeEventKind,
  type ChromeEventsRequestV1,
  type ChromeEventsResponseV1,
} from '@/generated/protocol/chrome/events/v1';

export {
  PROTOCOL as AuthStatusProtocol,
  VERSION as AuthStatusVersion,
  WIRE as AuthStatusWire,
  type ChromeAuthAuditEntry,
  type ChromeAuthDecision,
  type ChromeAuthRequestStatus,
  type ChromeAuthRequestView,
  type ChromeAuthScope,
  type ChromeAuthStatusRequestV1,
  type ChromeAuthStatusResponseV1,
  type ChromeOriginPolicyView,
  type ChromeRemoteControlView,
  type ChromeRemoteReadiness,
} from '@/generated/protocol/chrome/auth-status/v1';

export {
  PROTOCOL as AuthRequestProtocol,
  VERSION as AuthRequestVersion,
  WIRE as AuthRequestWire,
  type ChromeAuthRequestRequestV1,
  type ChromeAuthRequestResponseV1,
} from '@/generated/protocol/chrome/auth-request/v1';

export {
  PROTOCOL as AuthDecideProtocol,
  VERSION as AuthDecideVersion,
  WIRE as AuthDecideWire,
  type ChromeAuthDecideRequestV1,
  type ChromeAuthDecideResponseV1,
} from '@/generated/protocol/chrome/auth-decide/v1';

export {
  PROTOCOL as AuthRevokeProtocol,
  VERSION as AuthRevokeVersion,
  WIRE as AuthRevokeWire,
  type ChromeAuthRevokeRequestV1,
  type ChromeAuthRevokeResponseV1,
} from '@/generated/protocol/chrome/auth-revoke/v1';

export const CHROME_AUTOMATION_VERSION = 1;

export const CHROME_AUTOMATION_UNITS = Object.freeze({
  tabs: 'chrome.tabs',
  tabOpen: 'chrome.tab-open',
  tabClose: 'chrome.tab-close',
  tabActivate: 'chrome.tab-activate',
  navigate: 'chrome.navigate',
  reload: 'chrome.reload',
  back: 'chrome.back',
  forward: 'chrome.forward',
  snapshot: 'chrome.snapshot',
  screenshot: 'chrome.screenshot',
  click: 'chrome.click',
  type: 'chrome.type',
  press: 'chrome.press',
  scroll: 'chrome.scroll',
  leaseAcquire: 'chrome.lease-acquire',
  leaseRelease: 'chrome.lease-release',
  viewSubscribe: 'chrome.view-subscribe',
  viewUnsubscribe: 'chrome.view-unsubscribe',
  viewFrame: 'chrome.view-frame',
  events: 'chrome.events',
  authStatus: 'chrome.auth-status',
  authRequest: 'chrome.auth-request',
  authDecide: 'chrome.auth-decide',
  authRevoke: 'chrome.auth-revoke',
} as const);
