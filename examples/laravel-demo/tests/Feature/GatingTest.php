<?php

namespace Tests\Feature;

use Astrolab\Facades\Astrolab;
use Tests\TestCase;

class GatingTest extends TestCase
{
    public function test_outside_the_local_environment_the_dashboard_is_forbidden(): void
    {
        $this->get('/demo')->assertForbidden();
        $this->get('/astrolab')->assertForbidden();
    }

    public function test_in_the_local_environment_a_guest_sees_the_dashboard(): void
    {
        $this->app['env'] = 'local';
        Astrolab::fake()->fakeResult([]);

        $this->get('/demo')->assertOk();
    }

    public function test_the_package_has_its_own_dashboard_beside_the_demo_page(): void
    {
        $this->app['env'] = 'local';

        $this->get('/astrolab/reports')->assertOk()->assertSee('Daily revenue');
    }

    public function test_the_root_redirects_to_the_dashboard(): void
    {
        $this->get('/')->assertRedirect('/demo');
    }
}
