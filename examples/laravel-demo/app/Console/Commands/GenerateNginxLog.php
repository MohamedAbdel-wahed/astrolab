<?php

namespace App\Console\Commands;

use App\Demo\NginxLogGenerator;
use Illuminate\Console\Command;

class GenerateNginxLog extends Command
{
    use DemoOptions;

    protected $signature = 'demo:nginx
        {--days=30 : How many days of requests}
        {--until= : First day NOT generated, YYYY-MM-DD (default: today, UTC)}
        {--seed=1 : Same seed and dates give the same file}';

    protected $description = "Write a made-up access log into the `nginx` source's base_dir.";

    public function handle(NginxLogGenerator $generator): int
    {
        if (($options = $this->demoOptions()) === null) {
            return self::FAILURE;
        }

        $configured = config('astrolab.sources.nginx.base_dir');
        $dir = str_starts_with($configured, '/') ? $configured : base_path($configured);
        if (! is_dir($dir)) {
            mkdir($dir, 0750, true);
        }

        $file = fopen($dir.'/access.log', 'w');
        $count = 0;
        foreach ($generator->lines(...$options) as $line) {
            fwrite($file, $line."\n");
            $count++;
        }
        fclose($file);

        $this->components->info("Wrote {$count} requests to access.log in {$configured}.");

        return self::SUCCESS;
    }
}
