<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Report;
use Astrolab\Support\Settings;
use Illuminate\Console\Command;
use Illuminate\Filesystem\Filesystem;

final class MakeReportCommand extends Command
{
    protected $signature = 'astrolab:make-report {name : Report class name, e.g. DailyRevenue} {--force : Overwrite an existing report}';

    protected $description = 'Create a report class in the configured reports directory.';

    public function handle(Settings $settings, Filesystem $files): int
    {
        $class = (string) $this->argument('name');

        // A class name, not a path: no separators, no traversal, StudlyCase.
        if (preg_match('/^[A-Z][A-Za-z0-9]{0,63}$/D', $class) !== 1) {
            $this->components->error('Report name must be a StudlyCase class name such as DailyRevenue.');

            return self::FAILURE;
        }

        $directory = $settings->reportsPath();
        $target = $directory.'/'.$class.'.php';
        if ($files->exists($target) && ! $this->option('force')) {
            $this->components->error(sprintf('%s.php already exists. Use --force to overwrite.', $class));

            return self::FAILURE;
        }

        $namespace = (string) $settings->get('reports.namespace', 'App\\Reports');
        $stub = (string) $files->get(__DIR__.'/../../stubs/report.stub');
        $contents = str_replace(['{{ namespace }}', '{{ class }}'], [$namespace, $class], $stub);

        $files->ensureDirectoryExists($directory);
        $files->put($target, $contents);

        $this->components->info(sprintf('Created %s.php. Run it with Astrolab::report(\'%s\').', $class, Report::nameFor($class)));

        return self::SUCCESS;
    }
}
