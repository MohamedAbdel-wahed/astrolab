<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Client\Transport;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Support\Json;
use Illuminate\Console\Command;

/**
 * Shared body of `compact`, `aggregate` and `prune`: ask the engine to do the work and report
 * what it said. Errors are shown by CODE; the exit status tells the scheduler whether it failed.
 */
abstract class MaintenanceCommand extends Command
{
    /** @return 'compact'|'aggregate'|'prune' */
    abstract protected function op(): string;

    public function handle(Transport $transport): int
    {
        try {
            $response = $transport->send($this->op(), []);
        } catch (AstrolabException $e) {
            $this->components->error(sprintf('%s failed%s: %s', $this->op(), $e->errorCode() !== null ? ' ['.$e->errorCode().']' : '', $e->getMessage()));

            return self::FAILURE;
        }

        $this->components->info(sprintf('%s finished (via %s).', $this->op(), $response->transport));
        if ($response->fallbackReason !== null) {
            $this->components->warn('Daemon unavailable, used the CLI: '.$response->fallbackReason);
        }
        if ($response->result !== []) {
            $this->line(Json::encode($response->result));
        }

        return self::SUCCESS;
    }
}
