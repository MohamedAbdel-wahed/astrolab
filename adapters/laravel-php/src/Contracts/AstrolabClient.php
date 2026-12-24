<?php

declare(strict_types=1);

namespace Astrolab\Contracts;

use Astrolab\EntryQuery;
use Astrolab\Query;
use Astrolab\Security;

/**
 * The public surface of Astrolab for PHP. Implemented by the real client and by the in-memory
 * fake, so a signature drift between them is a PHP type error, not a surprise in production.
 */
interface AstrolabClient extends QueryRunner
{
    /**
     * Buffer an event. No I/O: the batch is sent once per request/job by flush().
     *
     * @param  array<string, mixed>  $properties
     */
    public function track(string $name, array $properties = []): void;

    /** Ad-hoc aggregate over the default event store: these event names, or every event when none is given. */
    public function events(string ...$names): Query;

    /** Aggregate over a named log source. */
    public function logs(string $source): Query;

    /** Single entries of a named log source. */
    public function entries(string $source): EntryQuery;

    /**
     * @param  list<string|array{event: string, where?: \Astrolab\Filter}>  $steps
     */
    public function funnel(array $steps): Query;

    public function retention(string $cohortEvent): Query;

    public function security(): Security;

    /** A named report, resolved by kebab-case class name (`DailyRevenue` -> `daily-revenue`). */
    public function report(string $name): Query;

    /** Send everything buffered by track(). Never throws into the caller. */
    public function flush(): void;
}
