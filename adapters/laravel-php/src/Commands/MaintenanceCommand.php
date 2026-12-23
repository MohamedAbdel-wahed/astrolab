<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Client\Transport;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Exceptions\CompactionLocked;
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
            $response = $transport->send($this->op(), $this->payload());
        } catch (CompactionLocked $e) {
            $this->components->error(sprintf('Another compaction is running [%s]. Nothing was changed; run it again later.', $e->errorCode()));

            return self::FAILURE;
        } catch (AstrolabException $e) {
            $this->components->error($this->explain($e) ?? sprintf('%s failed%s: %s', $this->op(), $e->errorCode() !== null ? ' ['.$e->errorCode().']' : '', $e->getMessage()));

            return self::FAILURE;
        }

        $this->components->info(sprintf('%s finished (via %s).', $this->op(), $response->transport));
        if ($response->fallbackReason !== null) {
            $this->components->warn('Daemon unavailable, used the CLI: '.$response->fallbackReason);
        }
        $this->report($response->result);

        return self::SUCCESS;
    }

    /** What to say instead of the engine's own message, or null to show that. */
    protected function explain(AstrolabException $e): ?string
    {
        return null;
    }

    /**
     * The request's arguments. The same array goes to whichever transport answers.
     *
     * @return array<string, mixed>
     */
    protected function payload(): array
    {
        return [];
    }

    /**
     * Print the engine's result.
     *
     * @param  array<mixed>  $result
     */
    protected function report(array $result): void
    {
        if ($result !== []) {
            $this->line(Json::encode($result));
        }
    }
}
