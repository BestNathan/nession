import {
  PROTOCOL as ListProtocol, VERSION as ListVersion, WIRE as ListWire,
  type ChromeRequest as ChromeListRequestV1, type ChromeResponse as ChromeListResponseV1,
} from '@/generated/protocol/chrome/list/v1';
import {
  PROTOCOL as StatusProtocol, VERSION as StatusVersion, WIRE as StatusWire,
  type ChromeRequest as ChromeStatusRequestV1, type ChromeResponse as ChromeStatusResponseV1,
} from '@/generated/protocol/chrome/status/v1';
import {
  PROTOCOL as CreateProtocol, VERSION as CreateVersion, WIRE as CreateWire,
  type ChromeRequest as ChromeCreateRequestV1, type ChromeResponse as ChromeCreateResponseV1,
} from '@/generated/protocol/chrome/create/v1';
import {
  PROTOCOL as StartProtocol, VERSION as StartVersion, WIRE as StartWire,
  type ChromeRequest as ChromeStartRequestV1, type ChromeResponse as ChromeStartResponseV1,
} from '@/generated/protocol/chrome/start/v1';
import {
  PROTOCOL as StopProtocol, VERSION as StopVersion, WIRE as StopWire,
  type ChromeRequest as ChromeStopRequestV1, type ChromeResponse as ChromeStopResponseV1,
} from '@/generated/protocol/chrome/stop/v1';
import {
  PROTOCOL as DeleteProtocol, VERSION as DeleteVersion, WIRE as DeleteWire,
  type ChromeRequest as ChromeDeleteRequestV1, type ChromeResponse as ChromeDeleteResponseV1,
} from '@/generated/protocol/chrome/delete/v1';
import {
  PROTOCOL as DisconnectProtocol, VERSION as DisconnectVersion, WIRE as DisconnectWire,
  type ChromeRequest as ChromeDisconnectRequestV1, type ChromeResponse as ChromeDisconnectResponseV1,
} from '@/generated/protocol/chrome/disconnect/v1';
import {
  PROTOCOL as TabsProtocol, VERSION as TabsVersion, WIRE as TabsWire,
  type ChromeRequest as ChromeTabsRequestV1, type ChromeResponse as ChromeTabsResponseV1,
} from '@/generated/protocol/chrome/tabs/v1';
import {
  PROTOCOL as TabOpenProtocol, VERSION as TabOpenVersion, WIRE as TabOpenWire,
  type ChromeRequest as ChromeTabOpenRequestV1, type ChromeResponse as ChromeTabOpenResponseV1,
} from '@/generated/protocol/chrome/tab-open/v1';
import {
  PROTOCOL as TabCloseProtocol, VERSION as TabCloseVersion, WIRE as TabCloseWire,
  type ChromeRequest as ChromeTabCloseRequestV1, type ChromeResponse as ChromeTabCloseResponseV1,
} from '@/generated/protocol/chrome/tab-close/v1';
import {
  PROTOCOL as TabActivateProtocol, VERSION as TabActivateVersion, WIRE as TabActivateWire,
  type ChromeRequest as ChromeTabActivateRequestV1, type ChromeResponse as ChromeTabActivateResponseV1,
} from '@/generated/protocol/chrome/tab-activate/v1';
import {
  PROTOCOL as NavigateProtocol, VERSION as NavigateVersion, WIRE as NavigateWire,
  type ChromeRequest as ChromeNavigateRequestV1, type ChromeResponse as ChromeNavigateResponseV1,
} from '@/generated/protocol/chrome/navigate/v1';
import {
  PROTOCOL as ReloadProtocol, VERSION as ReloadVersion, WIRE as ReloadWire,
  type ChromeRequest as ChromeReloadRequestV1, type ChromeResponse as ChromeReloadResponseV1,
} from '@/generated/protocol/chrome/reload/v1';
import {
  PROTOCOL as BackProtocol, VERSION as BackVersion, WIRE as BackWire,
  type ChromeRequest as ChromeBackRequestV1, type ChromeResponse as ChromeBackResponseV1,
} from '@/generated/protocol/chrome/back/v1';
import {
  PROTOCOL as ForwardProtocol, VERSION as ForwardVersion, WIRE as ForwardWire,
  type ChromeRequest as ChromeForwardRequestV1, type ChromeResponse as ChromeForwardResponseV1,
} from '@/generated/protocol/chrome/forward/v1';
import {
  PROTOCOL as SnapshotProtocol, VERSION as SnapshotVersion, WIRE as SnapshotWire,
  type ChromeRequest as ChromeSnapshotRequestV1, type ChromeResponse as ChromeSnapshotResponseV1,
} from '@/generated/protocol/chrome/snapshot/v1';
import {
  PROTOCOL as ScreenshotProtocol, VERSION as ScreenshotVersion, WIRE as ScreenshotWire,
  type ChromeRequest as ChromeScreenshotRequestV1, type ChromeResponse as ChromeScreenshotResponseV1,
} from '@/generated/protocol/chrome/screenshot/v1';
import {
  PROTOCOL as ClickProtocol, VERSION as ClickVersion, WIRE as ClickWire,
  type ChromeRequest as ChromeClickRequestV1, type ChromeResponse as ChromeClickResponseV1,
} from '@/generated/protocol/chrome/click/v1';
import {
  PROTOCOL as TypeProtocol, VERSION as TypeVersion, WIRE as TypeWire,
  type ChromeRequest as ChromeTypeRequestV1, type ChromeResponse as ChromeTypeResponseV1,
} from '@/generated/protocol/chrome/type/v1';
import {
  PROTOCOL as PressProtocol, VERSION as PressVersion, WIRE as PressWire,
  type ChromeRequest as ChromePressRequestV1, type ChromeResponse as ChromePressResponseV1,
} from '@/generated/protocol/chrome/press/v1';
import {
  PROTOCOL as ScrollProtocol, VERSION as ScrollVersion, WIRE as ScrollWire,
  type ChromeRequest as ChromeScrollRequestV1, type ChromeResponse as ChromeScrollResponseV1,
} from '@/generated/protocol/chrome/scroll/v1';
import {
  PROTOCOL as LeaseAcquireProtocol, VERSION as LeaseAcquireVersion, WIRE as LeaseAcquireWire,
  type ChromeRequest as ChromeLeaseAcquireRequestV1, type ChromeResponse as ChromeLeaseAcquireResponseV1,
} from '@/generated/protocol/chrome/lease-acquire/v1';
import {
  PROTOCOL as LeaseReleaseProtocol, VERSION as LeaseReleaseVersion, WIRE as LeaseReleaseWire,
  type ChromeRequest as ChromeLeaseReleaseRequestV1, type ChromeResponse as ChromeLeaseReleaseResponseV1,
} from '@/generated/protocol/chrome/lease-release/v1';
import {
  PROTOCOL as ViewSubscribeProtocol, VERSION as ViewSubscribeVersion, WIRE as ViewSubscribeWire,
  type ChromeRequest as ChromeViewSubscribeRequestV1, type ChromeResponse as ChromeViewSubscribeResponseV1,
} from '@/generated/protocol/chrome/view-subscribe/v1';
import {
  PROTOCOL as ViewUnsubscribeProtocol, VERSION as ViewUnsubscribeVersion, WIRE as ViewUnsubscribeWire,
  type ChromeRequest as ChromeViewUnsubscribeRequestV1, type ChromeResponse as ChromeViewUnsubscribeResponseV1,
} from '@/generated/protocol/chrome/view-unsubscribe/v1';
import {
  PROTOCOL as ViewFrameProtocol, VERSION as ViewFrameVersion, WIRE as ViewFrameWire,
  type ChromeRequest as ChromeViewFrameRequestV1, type ChromeResponse as ChromeViewFrameResponseV1,
} from '@/generated/protocol/chrome/view-frame/v1';
import {
  PROTOCOL as EventsProtocol, VERSION as EventsVersion, WIRE as EventsWire,
  type ChromeRequest as ChromeEventsRequestV1, type ChromeResponse as ChromeEventsResponseV1,
} from '@/generated/protocol/chrome/events/v1';
import {
  PROTOCOL as AuthStatusProtocol, VERSION as AuthStatusVersion, WIRE as AuthStatusWire,
  type ChromeRequest as ChromeAuthStatusRequestV1, type ChromeResponse as ChromeAuthStatusResponseV1,
} from '@/generated/protocol/chrome/auth-status/v1';
import {
  PROTOCOL as AuthRequestProtocol, VERSION as AuthRequestVersion, WIRE as AuthRequestWire,
  type ChromeRequest as ChromeAuthRequestRequestV1, type ChromeResponse as ChromeAuthRequestResponseV1,
} from '@/generated/protocol/chrome/auth-request/v1';
import {
  PROTOCOL as AuthDecideProtocol, VERSION as AuthDecideVersion, WIRE as AuthDecideWire,
  type ChromeRequest as ChromeAuthDecideRequestV1, type ChromeResponse as ChromeAuthDecideResponseV1,
} from '@/generated/protocol/chrome/auth-decide/v1';
import {
  PROTOCOL as AuthRevokeProtocol, VERSION as AuthRevokeVersion, WIRE as AuthRevokeWire,
  type ChromeRequest as ChromeAuthRevokeRequestV1, type ChromeResponse as ChromeAuthRevokeResponseV1,
} from '@/generated/protocol/chrome/auth-revoke/v1';
import { addressedPayload, resolveContract } from '@/platform/protocol';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

export type Targeted<Request> = Request & { agent_id: string };

/**
 * Typed client surface for Agent-owned Chrome lifecycle (#5307) and
 * automation / shared control / view stream (#5309) Protocol Units.
 */
export interface ChromeClient {
  supportsUnit(agentId: string, unit: string, version?: number): boolean;
  list(payload: Targeted<ChromeListRequestV1>): Promise<ChromeListResponseV1>;
  status(payload: Targeted<ChromeStatusRequestV1>): Promise<ChromeStatusResponseV1>;
  create(payload: Targeted<ChromeCreateRequestV1>): Promise<ChromeCreateResponseV1>;
  start(payload: Targeted<ChromeStartRequestV1>): Promise<ChromeStartResponseV1>;
  stop(payload: Targeted<ChromeStopRequestV1>): Promise<ChromeStopResponseV1>;
  delete(payload: Targeted<ChromeDeleteRequestV1>): Promise<ChromeDeleteResponseV1>;
  disconnect(payload: Targeted<ChromeDisconnectRequestV1>): Promise<ChromeDisconnectResponseV1>;
  tabs(payload: Targeted<ChromeTabsRequestV1>): Promise<ChromeTabsResponseV1>;
  tabOpen(payload: Targeted<ChromeTabOpenRequestV1>): Promise<ChromeTabOpenResponseV1>;
  tabClose(payload: Targeted<ChromeTabCloseRequestV1>): Promise<ChromeTabCloseResponseV1>;
  tabActivate(payload: Targeted<ChromeTabActivateRequestV1>): Promise<ChromeTabActivateResponseV1>;
  navigate(payload: Targeted<ChromeNavigateRequestV1>): Promise<ChromeNavigateResponseV1>;
  reload(payload: Targeted<ChromeReloadRequestV1>): Promise<ChromeReloadResponseV1>;
  back(payload: Targeted<ChromeBackRequestV1>): Promise<ChromeBackResponseV1>;
  forward(payload: Targeted<ChromeForwardRequestV1>): Promise<ChromeForwardResponseV1>;
  snapshot(payload: Targeted<ChromeSnapshotRequestV1>): Promise<ChromeSnapshotResponseV1>;
  screenshot(payload: Targeted<ChromeScreenshotRequestV1>): Promise<ChromeScreenshotResponseV1>;
  click(payload: Targeted<ChromeClickRequestV1>): Promise<ChromeClickResponseV1>;
  typeText(payload: Targeted<ChromeTypeRequestV1>): Promise<ChromeTypeResponseV1>;
  press(payload: Targeted<ChromePressRequestV1>): Promise<ChromePressResponseV1>;
  scroll(payload: Targeted<ChromeScrollRequestV1>): Promise<ChromeScrollResponseV1>;
  leaseAcquire(payload: Targeted<ChromeLeaseAcquireRequestV1>): Promise<ChromeLeaseAcquireResponseV1>;
  leaseRelease(payload: Targeted<ChromeLeaseReleaseRequestV1>): Promise<ChromeLeaseReleaseResponseV1>;
  viewSubscribe(payload: Targeted<ChromeViewSubscribeRequestV1>): Promise<ChromeViewSubscribeResponseV1>;
  viewUnsubscribe(payload: Targeted<ChromeViewUnsubscribeRequestV1>): Promise<ChromeViewUnsubscribeResponseV1>;
  viewFrame(payload: Targeted<ChromeViewFrameRequestV1>): Promise<ChromeViewFrameResponseV1>;
  events(payload: Targeted<ChromeEventsRequestV1>): Promise<ChromeEventsResponseV1>;
  authStatus(payload: Targeted<ChromeAuthStatusRequestV1>): Promise<ChromeAuthStatusResponseV1>;
  authRequest(payload: Targeted<ChromeAuthRequestRequestV1>): Promise<ChromeAuthRequestResponseV1>;
  authDecide(payload: Targeted<ChromeAuthDecideRequestV1>): Promise<ChromeAuthDecideResponseV1>;
  authRevoke(payload: Targeted<ChromeAuthRevokeRequestV1>): Promise<ChromeAuthRevokeResponseV1>;
}

export class ChromePlugin implements TransportPlugin, ChromeClient {
  readonly name = 'chrome';
  private connection: PluginSurface | null = null;
  private generation = 0;

  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    return () => {
      if (this.generation === generation) {
        this.connection = null;
      }
    };
  }

  supportsUnit(agentId: string, unit: string, version = 1): boolean {
    if (!this.connection) {
      return false;
    }
    const resolution = resolveContract(unit, [version], this.connection.protocols.targetProtocols(agentId));
    return resolution.kind === 'resolved';
  }

  list(payload: Targeted<ChromeListRequestV1>): Promise<ChromeListResponseV1> {
    return this.requireConnection().request<ChromeListResponseV1>(ListWire, this.addressed(ListProtocol, ListVersion, payload));
  }

  status(payload: Targeted<ChromeStatusRequestV1>): Promise<ChromeStatusResponseV1> {
    return this.requireConnection().request<ChromeStatusResponseV1>(StatusWire, this.addressed(StatusProtocol, StatusVersion, payload));
  }

  create(payload: Targeted<ChromeCreateRequestV1>): Promise<ChromeCreateResponseV1> {
    return this.requireConnection().request<ChromeCreateResponseV1>(CreateWire, this.addressed(CreateProtocol, CreateVersion, payload));
  }

  start(payload: Targeted<ChromeStartRequestV1>): Promise<ChromeStartResponseV1> {
    return this.requireConnection().request<ChromeStartResponseV1>(StartWire, this.addressed(StartProtocol, StartVersion, payload));
  }

  stop(payload: Targeted<ChromeStopRequestV1>): Promise<ChromeStopResponseV1> {
    return this.requireConnection().request<ChromeStopResponseV1>(StopWire, this.addressed(StopProtocol, StopVersion, payload));
  }

  delete(payload: Targeted<ChromeDeleteRequestV1>): Promise<ChromeDeleteResponseV1> {
    return this.requireConnection().request<ChromeDeleteResponseV1>(DeleteWire, this.addressed(DeleteProtocol, DeleteVersion, payload));
  }

  disconnect(payload: Targeted<ChromeDisconnectRequestV1>): Promise<ChromeDisconnectResponseV1> {
    return this.requireConnection().request<ChromeDisconnectResponseV1>(DisconnectWire, this.addressed(DisconnectProtocol, DisconnectVersion, payload));
  }

  tabs(payload: Targeted<ChromeTabsRequestV1>): Promise<ChromeTabsResponseV1> {
    return this.requireConnection().request<ChromeTabsResponseV1>(TabsWire, this.addressed(TabsProtocol, TabsVersion, payload));
  }

  tabOpen(payload: Targeted<ChromeTabOpenRequestV1>): Promise<ChromeTabOpenResponseV1> {
    return this.requireConnection().request<ChromeTabOpenResponseV1>(TabOpenWire, this.addressed(TabOpenProtocol, TabOpenVersion, payload));
  }

  tabClose(payload: Targeted<ChromeTabCloseRequestV1>): Promise<ChromeTabCloseResponseV1> {
    return this.requireConnection().request<ChromeTabCloseResponseV1>(TabCloseWire, this.addressed(TabCloseProtocol, TabCloseVersion, payload));
  }

  tabActivate(payload: Targeted<ChromeTabActivateRequestV1>): Promise<ChromeTabActivateResponseV1> {
    return this.requireConnection().request<ChromeTabActivateResponseV1>(TabActivateWire, this.addressed(TabActivateProtocol, TabActivateVersion, payload));
  }

  navigate(payload: Targeted<ChromeNavigateRequestV1>): Promise<ChromeNavigateResponseV1> {
    return this.requireConnection().request<ChromeNavigateResponseV1>(NavigateWire, this.addressed(NavigateProtocol, NavigateVersion, payload));
  }

  reload(payload: Targeted<ChromeReloadRequestV1>): Promise<ChromeReloadResponseV1> {
    return this.requireConnection().request<ChromeReloadResponseV1>(ReloadWire, this.addressed(ReloadProtocol, ReloadVersion, payload));
  }

  back(payload: Targeted<ChromeBackRequestV1>): Promise<ChromeBackResponseV1> {
    return this.requireConnection().request<ChromeBackResponseV1>(BackWire, this.addressed(BackProtocol, BackVersion, payload));
  }

  forward(payload: Targeted<ChromeForwardRequestV1>): Promise<ChromeForwardResponseV1> {
    return this.requireConnection().request<ChromeForwardResponseV1>(ForwardWire, this.addressed(ForwardProtocol, ForwardVersion, payload));
  }

  snapshot(payload: Targeted<ChromeSnapshotRequestV1>): Promise<ChromeSnapshotResponseV1> {
    return this.requireConnection().request<ChromeSnapshotResponseV1>(SnapshotWire, this.addressed(SnapshotProtocol, SnapshotVersion, payload));
  }

  screenshot(payload: Targeted<ChromeScreenshotRequestV1>): Promise<ChromeScreenshotResponseV1> {
    return this.requireConnection().request<ChromeScreenshotResponseV1>(ScreenshotWire, this.addressed(ScreenshotProtocol, ScreenshotVersion, payload));
  }

  click(payload: Targeted<ChromeClickRequestV1>): Promise<ChromeClickResponseV1> {
    return this.requireConnection().request<ChromeClickResponseV1>(ClickWire, this.addressed(ClickProtocol, ClickVersion, payload));
  }

  typeText(payload: Targeted<ChromeTypeRequestV1>): Promise<ChromeTypeResponseV1> {
    return this.requireConnection().request<ChromeTypeResponseV1>(TypeWire, this.addressed(TypeProtocol, TypeVersion, payload));
  }

  press(payload: Targeted<ChromePressRequestV1>): Promise<ChromePressResponseV1> {
    return this.requireConnection().request<ChromePressResponseV1>(PressWire, this.addressed(PressProtocol, PressVersion, payload));
  }

  scroll(payload: Targeted<ChromeScrollRequestV1>): Promise<ChromeScrollResponseV1> {
    return this.requireConnection().request<ChromeScrollResponseV1>(ScrollWire, this.addressed(ScrollProtocol, ScrollVersion, payload));
  }

  leaseAcquire(payload: Targeted<ChromeLeaseAcquireRequestV1>): Promise<ChromeLeaseAcquireResponseV1> {
    return this.requireConnection().request<ChromeLeaseAcquireResponseV1>(LeaseAcquireWire, this.addressed(LeaseAcquireProtocol, LeaseAcquireVersion, payload));
  }

  leaseRelease(payload: Targeted<ChromeLeaseReleaseRequestV1>): Promise<ChromeLeaseReleaseResponseV1> {
    return this.requireConnection().request<ChromeLeaseReleaseResponseV1>(LeaseReleaseWire, this.addressed(LeaseReleaseProtocol, LeaseReleaseVersion, payload));
  }

  viewSubscribe(payload: Targeted<ChromeViewSubscribeRequestV1>): Promise<ChromeViewSubscribeResponseV1> {
    return this.requireConnection().request<ChromeViewSubscribeResponseV1>(ViewSubscribeWire, this.addressed(ViewSubscribeProtocol, ViewSubscribeVersion, payload));
  }

  viewUnsubscribe(payload: Targeted<ChromeViewUnsubscribeRequestV1>): Promise<ChromeViewUnsubscribeResponseV1> {
    return this.requireConnection().request<ChromeViewUnsubscribeResponseV1>(ViewUnsubscribeWire, this.addressed(ViewUnsubscribeProtocol, ViewUnsubscribeVersion, payload));
  }

  viewFrame(payload: Targeted<ChromeViewFrameRequestV1>): Promise<ChromeViewFrameResponseV1> {
    return this.requireConnection().request<ChromeViewFrameResponseV1>(ViewFrameWire, this.addressed(ViewFrameProtocol, ViewFrameVersion, payload));
  }

  events(payload: Targeted<ChromeEventsRequestV1>): Promise<ChromeEventsResponseV1> {
    return this.requireConnection().request<ChromeEventsResponseV1>(EventsWire, this.addressed(EventsProtocol, EventsVersion, payload));
  }

  authStatus(payload: Targeted<ChromeAuthStatusRequestV1>): Promise<ChromeAuthStatusResponseV1> {
    return this.requireConnection().request<ChromeAuthStatusResponseV1>(AuthStatusWire, this.addressed(AuthStatusProtocol, AuthStatusVersion, payload));
  }

  authRequest(payload: Targeted<ChromeAuthRequestRequestV1>): Promise<ChromeAuthRequestResponseV1> {
    return this.requireConnection().request<ChromeAuthRequestResponseV1>(AuthRequestWire, this.addressed(AuthRequestProtocol, AuthRequestVersion, payload));
  }

  authDecide(payload: Targeted<ChromeAuthDecideRequestV1>): Promise<ChromeAuthDecideResponseV1> {
    return this.requireConnection().request<ChromeAuthDecideResponseV1>(AuthDecideWire, this.addressed(AuthDecideProtocol, AuthDecideVersion, payload));
  }

  authRevoke(payload: Targeted<ChromeAuthRevokeRequestV1>): Promise<ChromeAuthRevokeResponseV1> {
    return this.requireConnection().request<ChromeAuthRevokeResponseV1>(AuthRevokeWire, this.addressed(AuthRevokeProtocol, AuthRevokeVersion, payload));
  }

  private addressed(unit: string, version: number, payload: Targeted<Record<string, unknown>>): Record<string, unknown> {
    const connection = this.requireConnection();
    const target = payload.agent_id;
    return addressedPayload({
      unit,
      target,
      requirements: [version],
      protocols: connection.protocols.targetProtocols(target),
      payload,
    });
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('Chrome transport is not connected');
    }
    return this.connection;
  }
}

export const chromeApi = new ChromePlugin();
