<?php

namespace Tests\Feature;

use Tests\TestCase;

class NginxCommandTest extends TestCase
{
    private const LINE = '/^\d+\.\d+\.\d+\.\d+ - - \[\d\d\/[A-Z][a-z]{2}\/\d{4}:\d\d:\d\d:\d\d \+0000\] "(GET|POST) \/\S* HTTP\/1\.1" \d{3} \d+ "[^"]*" "[^"]*" \d+\.\d{3}$/';

    private string $dir;

    protected function setUp(): void
    {
        parent::setUp();
        $this->dir = sys_get_temp_dir().'/astrolab-demo-'.bin2hex(random_bytes(6));
        config(['astrolab.sources.nginx.base_dir' => $this->dir]);
    }

    protected function tearDown(): void
    {
        @unlink($this->dir.'/access.log');
        @rmdir($this->dir);
        parent::tearDown();
    }

    private function generate(): string
    {
        $this->artisan('demo:nginx', ['--days' => 2, '--until' => '2026-12-01'])->assertSuccessful();

        return file_get_contents($this->dir.'/access.log');
    }

    public function test_it_writes_the_configured_log_format_deterministically(): void
    {
        $log = $this->generate();
        $lines = explode("\n", rtrim($log, "\n"));

        $this->assertGreaterThan(100, count($lines));
        foreach ($lines as $line) {
            $this->assertMatchesRegularExpression(self::LINE, $line);
        }
        $this->assertStringContainsString('[29/Nov/2026:', $lines[0]);
        $this->assertStringContainsString('[30/Nov/2026:', end($lines));
        $this->assertSame($log, $this->generate());
    }

    public function test_the_wired_source_points_at_the_generated_file_and_groups_ids(): void
    {
        $source = (require config_path('astrolab.php'))['sources']['nginx'];

        $this->assertSame('storage/app/nginx', $source['base_dir']);
        $this->assertSame('access.log*', $source['glob']);
        $this->assertContains(['match' => '/products/:id'], $source['endpoint_rules']);
    }
}
