import { PROTOCOL as ListProtocol, VERSION as ListVersion, WIRE as ListWire,
  type ChromeRequest as ListRequest, type ChromeResponse as ListResponse,
} from '@/generated/protocol/chrome/list/v1';
import { PROTOCOL as StatusProtocol, VERSION as StatusVersion, WIRE as StatusWire,
  type ChromeRequest as StatusRequest, type ChromeResponse as StatusResponse,
} from '@/generated/protocol/chrome/status/v1';
import { PROTOCOL as CreateProtocol, VERSION as CreateVersion, WIRE as CreateWire,
  type ChromeRequest as CreateRequest, type ChromeResponse as CreateResponse,
} from '@/generated/protocol/chrome/create/v1';
import { PROTOCOL as StartProtocol, VERSION as StartVersion, WIRE as StartWire,
  type ChromeRequest as StartRequest, type ChromeResponse as StartResponse,
} from '@/generated/protocol/chrome/start/v1';
import { PROTOCOL as StopProtocol, VERSION as StopVersion, WIRE as StopWire,
  type ChromeRequest as StopRequest, type ChromeResponse as StopResponse,
} from '@/generated/protocol/chrome/stop/v1';
import { PROTOCOL as DeleteProtocol, VERSION as DeleteVersion, WIRE as DeleteWire,
  type ChromeRequest as DeleteRequest, type ChromeResponse as DeleteResponse,
} from '@/generated/protocol/chrome/delete/v1';
import { PROTOCOL as DisconnectProtocol, VERSION as DisconnectVersion, WIRE as DisconnectWire,
  type ChromeRequest as DisconnectRequest, type ChromeResponse as DisconnectResponse,
} from '@/generated/protocol/chrome/disconnect/v1';
import { addressedPayload } from '@/platform/protocol';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

type Targeted<Request> = Request & { agent_id: string };

export class ChromePlugin implements TransportPlugin {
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

  list(payload: Targeted<ListRequest>): Promise<ListResponse> {
    return this.requireConnection().request<ListResponse>(
      ListWire, this.addressed(ListProtocol, ListVersion, payload),
    );
  }

  status(payload: Targeted<StatusRequest>): Promise<StatusResponse> {
    return this.requireConnection().request<StatusResponse>(
      StatusWire, this.addressed(StatusProtocol, StatusVersion, payload),
    );
  }

  create(payload: Targeted<CreateRequest>): Promise<CreateResponse> {
    return this.requireConnection().request<CreateResponse>(
      CreateWire, this.addressed(CreateProtocol, CreateVersion, payload),
    );
  }

  start(payload: Targeted<StartRequest>): Promise<StartResponse> {
    return this.requireConnection().request<StartResponse>(
      StartWire, this.addressed(StartProtocol, StartVersion, payload),
    );
  }

  stop(payload: Targeted<StopRequest>): Promise<StopResponse> {
    return this.requireConnection().request<StopResponse>(
      StopWire, this.addressed(StopProtocol, StopVersion, payload),
    );
  }

  delete(payload: Targeted<DeleteRequest>): Promise<DeleteResponse> {
    return this.requireConnection().request<DeleteResponse>(
      DeleteWire, this.addressed(DeleteProtocol, DeleteVersion, payload),
    );
  }

  disconnect(payload: Targeted<DisconnectRequest>): Promise<DisconnectResponse> {
    return this.requireConnection().request<DisconnectResponse>(
      DisconnectWire, this.addressed(DisconnectProtocol, DisconnectVersion, payload),
    );
  }

  private addressed(
    unit: string,
    version: number,
    payload: Targeted<Record<string, unknown>>,
  ): Record<string, unknown> {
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
