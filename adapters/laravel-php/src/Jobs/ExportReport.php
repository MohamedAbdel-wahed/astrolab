<?php

declare(strict_types=1);

namespace Astrolab\Jobs;

use Astrolab\Contracts\AstrolabClient;
use Astrolab\Events\ExportFinished;
use Illuminate\Bus\Queueable;
use Illuminate\Contracts\Events\Dispatcher;
use Illuminate\Contracts\Queue\ShouldQueue;
use Illuminate\Queue\InteractsWithQueue;
use Illuminate\Queue\SerializesModels;

/**
 * A heavy export, run by a queue worker instead of in the request. The job carries a spec that
 * `Query::toSpec()` already validated, so a bad query fails at dispatch, in the caller.
 *
 * It is NOT retried: an export with `overwrite = false` would fail on the second attempt, and
 * one with `overwrite = true` would redo the work for nothing.
 */
final class ExportReport implements ShouldQueue
{
    use InteractsWithQueue;
    use Queueable;
    use SerializesModels;

    public int $tries = 1;

    /**
     * @param  array<string, mixed>  $spec
     */
    public function __construct(public readonly array $spec)
    {
        $queue = \Illuminate\Container\Container::getInstance()->make('config');
        $this->onConnection($queue->get('astrolab.queue.connection'));
        $this->onQueue($queue->get('astrolab.queue.queue'));
    }

    public function handle(AstrolabClient $astrolab, Dispatcher $events): void
    {
        $events->dispatch(new ExportFinished($astrolab->exportSpec($this->spec)));
    }
}
