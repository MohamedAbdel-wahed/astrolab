<?php

declare(strict_types=1);

use Astrolab\Client\Transport;
use Astrolab\Dashboard\Marks;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\ScriptedTransport;

beforeEach(function () {
    config(['app.key' => 'base64:'.base64_encode(str_repeat('k', 32))]);
    app()->instance('env', 'local');
    $this->travelTo('2026-12-24 12:00:00');
    $this->dir = Engine::dir();
    $this->file = $this->dir.'/marks.json';
    app()->bind(Marks::class, fn () => new Marks($this->file));
    $this->withSession(['_token' => 'of-the-page'])->withHeader('X-CSRF-TOKEN', 'of-the-page');
});

/** An engine with these entries, newest first, and the groups given. */
function markedLog(array $entries, array $groups = []): void
{
    $full = static fn (array $entry): array => $entry + ['level' => 'ERROR', 'channel' => 'production', 'truncated' => false];
    app()->instance(Transport::class, new ScriptedTransport(static function (array $payload) use ($entries, $groups, $full): array {
        if (isset($payload['spec_version'])) {
            return ScriptedTransport::result(['events' => 'i64'], []);
        }
        $entries = array_map($full, $entries);
        if (($payload['mode'] ?? '') === 'entry') {
            $entries = array_values(array_filter($entries, static fn (array $entry): bool => $entry['id'] === $payload['id']));
        }

        return ['source' => 'app_log', 'parser' => 'laravel', 'entries' => $entries, 'groups' => array_map($full, $groups), 'next' => null, 'complete' => true, 'reached' => '2026-12-17T12:00:00Z', 'unreadable_lines' => 0];
    }));
    app()->forgetInstance('astrolab');
}

it('folds away what is marked, with all that is the same, and shows it again when it happens again', function () {
    $old = [['id' => '1-9', 'ts' => '2026-12-24T09:00:00Z', 'message' => 'Order 9 failed'], ['id' => '1-5', 'ts' => '2026-12-24T08:00:00Z', 'message' => 'Card declined'], ['id' => '1-1', 'ts' => '2026-12-24T07:00:00Z', 'message' => 'Order 1 failed']];
    markedLog($old);
    $this->get('/astrolab/logs/app_log')->assertOk()->assertDontSee('marked as done')->assertSee('value="app_log/1-9"', false);

    $this->post('/astrolab/done', ['done' => 'app_log/1-9', 'back' => '/astrolab/logs/app_log?range=24h'])->assertRedirect('/astrolab/logs/app_log?range=24h');
    $page = (string) $this->get('/astrolab/logs/app_log')->getContent();
    expect(substr_count($page, '1 marked as done'))->toBe(2)->and(substr_count($page, 'name="undo"'))->toBe(2)->and(substr_count($page, 'name="done"'))->toBe(1);
    $this->get('/astrolab/logs/app_log/1-1')->assertSee('Marked as done')->assertSee('Mark as not done');
    // Nothing of the log is kept in the file.
    expect((string) file_get_contents($this->file))->not->toContain('Order')->toContain('app_log');

    markedLog([['id' => '1-20', 'ts' => '2026-12-24T12:00:01Z', 'message' => 'Order 20 failed'], ...$old]);
    $page = (string) $this->get('/astrolab/logs/app_log')->getContent();
    expect(substr_count($page, 'name="done"'))->toBe(2)->and($page)->toContain('value="app_log/1-20"');
    $this->get('/astrolab/logs/app_log/1-20')->assertSee('Came back');

    $this->postJson('/astrolab/done', ['undo' => 'app_log/1-1'])->assertOk();
    $this->get('/astrolab/logs/app_log')->assertDontSee('marked as done');
});

it('leaves it out of the first page, and puts it last among what repeats', function () {
    $group = static fn (string $id, string $message, string $last): array => ['id' => $id, 'message' => $message, 'count' => 3, 'first' => '2026-12-20T00:00:00Z', 'last' => $last];
    $entries = [['id' => '1-9', 'ts' => '2026-12-24T09:00:00Z', 'message' => 'Order 9 failed'], ['id' => '1-5', 'ts' => '2026-12-24T08:00:00Z', 'message' => 'Card declined']];
    markedLog($entries, [$group('1-9', 'Order 9 failed', '2026-12-24T09:00:00Z'), $group('1-5', 'Card declined', '2026-12-24T08:00:00Z')]);
    $this->get('/astrolab')->assertSee('2 problems need your attention');

    $this->postJson('/astrolab/done', ['done' => 'app_log/1-9'])->assertOk();
    $this->get('/astrolab')->assertSee('1 problem needs your attention')->assertSee('1 marked as done is left out')->assertDontSee('Order 9 failed');
    $this->get('/astrolab/logs/app_log?view=groups')->assertSeeInOrder(['Card declined', '1 marked as done', 'Order 9 failed']);
    $this->postJson('/astrolab/done', ['done' => 'app_log/1-5'])->assertOk();
    $this->get('/astrolab')->assertSee('Nothing new to look at');

    markedLog($entries, [$group('1-30', 'Order 30 failed', '2026-12-24T12:30:00Z')]);
    $this->get('/astrolab')->assertSee('1 problem needs your attention')->assertSee('Came back');
    $this->get('/astrolab/logs/app_log?view=groups')->assertSee('Came back')->assertDontSee('marked as done');
});

it('refuses what it cannot mark, and says why', function () {
    markedLog([['id' => '1-9', 'ts' => '2026-12-24T09:00:00Z', 'message' => 'Order 9 failed']]);
    $this->postJson('/astrolab/done', ['done' => 'app_log/gone'])->assertStatus(409)->assertSee('no longer in the log');
    foreach ([[], ['done' => 'nothing/1-9'], ['done' => 'app_log'], ['done' => ['app_log/1-9']]] as $body) {
        $this->postJson('/astrolab/done', $body)->assertNotFound();
    }
    // The file cannot be made: said on the page, and nothing breaks.
    $this->file = $this->dir.'/none/marks.json';
    $this->followingRedirects()->post('/astrolab/done', ['done' => 'app_log/1-9', 'back' => '/astrolab/logs/app_log'])->assertOk()->assertSee('The mark could not be saved');

    app()->instance('env', 'production');
    $this->postJson('/astrolab/done', ['done' => 'app_log/1-9'])->assertForbidden();
});

it('takes no click from another site', function () {
    markedLog([['id' => '1-9', 'ts' => '2026-12-24T09:00:00Z', 'message' => 'Order 9 failed']]);
    $this->withHeader('X-CSRF-TOKEN', 'guessed')->post('/astrolab/done', ['done' => 'app_log/1-9'])->assertStatus(419);
    expect(is_file($this->file))->toBeFalse();
});

it('goes back only to its own pages', function (mixed $back) {
    markedLog([['id' => '1-9', 'ts' => '2026-12-24T09:00:00Z', 'message' => 'Order 9 failed']]);
    $this->post('/astrolab/done', ['done' => 'app_log/1-9', 'back' => $back])->assertRedirect('/astrolab');
})->with(['https://example.com', '//example.com', '/other', '/astrolab\\@example.com', [['x']], null]);

it('reads a damaged file as no marks, and can write it again', function (string $text) {
    file_put_contents($this->file, $text);
    $entry = ['level' => 'ERROR', 'channel' => 'local', 'message' => 'Broken'];
    $marks = new Marks($this->file);
    expect($marks->state('app_log', $entry, '2026-12-24T09:00:00Z'))->toBe('')
        ->and($marks->set('app_log', $entry, true))->toBeTrue()
        ->and((new Marks($this->file))->state('app_log', $entry, '2026-12-24T09:00:00Z'))->toBe('done')
        ->and((new Marks($this->file))->state('other', $entry, '2026-12-24T09:00:00Z'))->toBe('');
})->with(['', '{"app_log":{"a', '[1,2]', '{"app_log":7}', str_repeat('x', 5000)]);

it('has no mark for what has no message or no time', function () {
    $marks = new Marks($this->file);
    expect($marks->state('app_log', ['message' => ''], '2026-12-24T09:00:00Z'))->toBeNull()
        ->and($marks->state('app_log', ['message' => 'x'], null))->toBeNull();
});
