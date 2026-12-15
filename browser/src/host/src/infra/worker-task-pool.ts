import { WorkerTaskPoolCore } from "./worker-task-pool-core.js";
import type {
  WorkerTaskInput,
  WorkerTaskOptions,
  WorkerTaskPoolOptions,
} from "./worker-task-pool.types.js";

/** Existing SDK surface; task custody remains an internal capability. */
export class WorkerTaskPool<Input, Output> {
  private readonly core: WorkerTaskPoolCore<Input, Output>;

  constructor(options: WorkerTaskPoolOptions<Output>) {
    this.core = new WorkerTaskPoolCore<Input, Output>(options, {
      close: (error) => this.close(error),
      getSnapshot: () => this.getSnapshot(),
    });
  }

  run(input: WorkerTaskInput<Input>, options: WorkerTaskOptions<Input>): Promise<Output> {
    return this.core.run(input, options);
  }

  get isClosed(): boolean {
    return this.core.isClosed;
  }

  getSnapshot() {
    return this.core.getSnapshot();
  }

  retryFailedRetirements(): Promise<void> {
    return this.core.retryFailedRetirements();
  }

  rotate(): Promise<void> {
    return this.core.rotate();
  }

  close(error?: Error): Promise<void> {
    return this.core.close(error);
  }
}
