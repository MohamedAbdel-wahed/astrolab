<?php

declare(strict_types=1);

namespace Astrolab\Contracts;

use Astrolab\ExportResult;
use Astrolab\Query;
use Astrolab\Result;

/**
 * The terminal half of a query: what `Query::get()` and `Query::export()` call. A Query builds a
 * spec and nothing more; running it is this interface's job.
 */
interface QueryRunner
{
    public function execute(Query $query): Result;

    public function export(Query $query): ExportResult;

    /**
     * Run an export from a spec that Query::toSpec() already produced and validated (the queued
     * job carries one across the queue boundary). Not for hand-written specs.
     *
     * @param  array<string, mixed>  $spec
     */
    public function exportSpec(array $spec): ExportResult;
}
