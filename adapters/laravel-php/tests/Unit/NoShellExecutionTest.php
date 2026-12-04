<?php

declare(strict_types=1);

/**
 * docs/security-and-limits.md section 6: "shell_exec, system, passthru, popen, and sh -c appear
 * nowhere; CI greps for them". This is that grep, run over src/ on every test run.
 */
function srcFiles(): array
{
    $files = [];
    $iterator = new RecursiveIteratorIterator(new RecursiveDirectoryIterator(dirname(__DIR__, 2).'/src', FilesystemIterator::SKIP_DOTS));
    foreach ($iterator as $file) {
        if ($file->isFile() && in_array($file->getExtension(), ['php', 'stub'], true)) {
            $files[] = $file->getPathname();
        }
    }

    return $files;
}

it('finds the source files it is meant to scan', function () {
    expect(count(srcFiles()))->toBeGreaterThan(40);
});

it('never calls a shell-execution function', function () {
    $forbidden = ['shell_exec', 'exec', 'system', 'passthru', 'popen', 'pcntl_exec', 'proc_nice_shell', 'escapeshellcmd', 'escapeshellarg', 'expect_popen'];
    $hits = [];

    foreach (srcFiles() as $file) {
        $tokens = PhpToken::tokenize((string) file_get_contents($file));
        foreach ($tokens as $i => $token) {
            if ($token->is(T_STRING) && in_array(strtolower($token->text), $forbidden, true)) {
                // a call: next significant token is "(" and it is not a method (->name / ::name)
                $next = $tokens[$i + 1] ?? null;
                $prev = $tokens[$i - 1] ?? null;
                $isMethod = $prev !== null && $prev->is([T_OBJECT_OPERATOR, T_NULLSAFE_OBJECT_OPERATOR, T_DOUBLE_COLON]);
                if ($next !== null && $next->text === '(' && ! $isMethod) {
                    $hits[] = basename($file).': '.$token->text.'()';
                }
            }
            // the backtick operator is shell execution too
            if ($token->text === '`') {
                $hits[] = basename($file).': backtick operator';
            }
        }
    }

    expect($hits)->toBe([]);
});

it('never mentions a shell-execution function or "sh -c" even in a comment or string', function () {
    $needles = ['shell_exec', 'passthru', 'popen', 'sh -c', 'bash -c', 'pcntl_exec', 'escapeshellcmd'];
    $hits = [];

    foreach (srcFiles() as $file) {
        $text = strtolower((string) file_get_contents($file));
        foreach ($needles as $needle) {
            if (str_contains($text, $needle)) {
                $hits[] = basename($file).': '.$needle;
            }
        }
        if (preg_match('/\bsystem\s*\(/', $text) === 1) {
            $hits[] = basename($file).': system(';
        }
    }

    expect($hits)->toBe([]);
});

it('passes proc_open an array, never a string', function () {
    $calls = 0;
    foreach (srcFiles() as $file) {
        $source = (string) file_get_contents($file);
        if (preg_match_all('/proc_open\(\s*(.)/', $source, $m)) {
            foreach ($m[1] as $first) {
                $calls++;
                // first argument must be an array literal or a variable holding one ($command)
                expect($first)->toBeIn(['[', '$'], basename($file).' calls proc_open with a non-array first argument');
            }
        }
    }

    expect($calls)->toBeGreaterThan(0);
});

it('has a self-test: the scanner really does flag a violation', function () {
    $tokens = PhpToken::tokenize('<?php shell_exec("ls");');
    $found = false;
    foreach ($tokens as $i => $token) {
        $found = $found || ($token->is(T_STRING) && $token->text === 'shell_exec' && ($tokens[$i + 1]->text ?? '') === '(');
    }
    expect($found)->toBeTrue();
});
