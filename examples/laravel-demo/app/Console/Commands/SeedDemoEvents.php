<?php

namespace App\Console\Commands;

use App\Demo\EventGenerator;
use Astrolab\Column;
use Astrolab\Facades\Astrolab;
use Illuminate\Console\Command;
use Illuminate\Log\Events\MessageLogged;
use Illuminate\Support\Facades\Event;

class SeedDemoEvents extends Command
{
    use DemoOptions;

    protected $signature = 'demo:seed
        {--days=90 : How many days of history}
        {--until= : First day NOT generated, YYYY-MM-DD (default: today, UTC)}
        {--seed=1 : Same seed and dates give the same events}
        {--force : Add events even though some are already stored}';

    protected $description = 'Track made-up EGP shop events through Astrolab.';

    public function handle(EventGenerator $generator): int
    {
        if (($options = $this->demoOptions()) === null) {
            return self::FAILURE;
        }

        $root = config('astrolab.storage.root');
        $root = str_starts_with($root, '/') ? $root : base_path($root);
        if (! $this->option('force') && is_dir($root.'/events')) {
            $this->components->error('Events are already stored; seeding again would double every total. Delete storage/astrolab/events first, or pass --force.');

            return self::FAILURE;
        }

        // flush() never throws (analytics must not break a request); it logs what it dropped.
        $dropped = 0;
        Event::listen(function (MessageLogged $log) use (&$dropped): void {
            if (str_starts_with($log->message, 'Astrolab ingest:')) {
                $dropped += $log->context['events'] ?? 1;
            }
        });

        $tracked = $orders = $revenue = 0;
        foreach ($generator->events(...$options) as [$name, $properties]) {
            Astrolab::track($name, $properties);
            if ($name === 'order_paid') {
                $orders++;
                $revenue += $properties['amount'];
            }
            // Well under the client's in-memory cap.
            if (++$tracked % 1_000 === 0) {
                Astrolab::flush();
                if ($dropped > 0) {
                    break;
                }
            }
        }
        Astrolab::flush();

        if ($dropped > 0) {
            $this->components->error("{$dropped} events were not stored. See storage/logs/laravel.log, then run php artisan astrolab:doctor.");

            return self::FAILURE;
        }

        $this->components->info("Sent {$tracked} events.");
        $this->line("Orders: {$orders}");
        $this->line('Revenue: EGP '.Column::decimalString((string) $revenue, 2));

        return self::SUCCESS;
    }
}
