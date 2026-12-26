<?php

declare(strict_types=1);

namespace App\Console;

use App\Service\DemoSiteService;
use App\Support\Config;
use InvalidArgumentException;

/**
 * 데모 사이트 명령(demo:seed · demo:sanitize · demo:account)의 입출력.
 */
final readonly class DemoCommand
{
    public function __construct(private DemoSiteService $site, private Config $config)
    {
    }

    public function run(string $command, string $action): string
    {
        return match ([$command, $action]) {
            ['demo:seed', ''] => sprintf('가상 회원 %d명 추가', $this->site->seed()),
            ['demo:sanitize', ''], ['demo:account', 'revoke'] => sprintf('회원 %d명 삭제, 가상 회원 다시 추가', $this->site->revoke()),
            ['demo:account', 'issue'] => $this->issue(),
            default => throw new InvalidArgumentException('사용법: demo:seed | demo:sanitize | demo:account issue|revoke'),
        };
    }

    private function issue(): string
    {
        $lines = ['데모 계정(지금만 표시)'];
        foreach ($this->site->issue() as $account) {
            $lines[] = "[{$account['label']}]";
            $lines[] = '로그인: ' . rtrim($this->config->appBaseUrl, '/') . '/' . $account['path'];
            $lines[] = '서비스: ' . $account['service'];
            $lines[] = '아이디: ' . $account['id'];
            $lines[] = '비밀번호: ' . $account['password'];
        }

        return implode("\n", $lines);
    }
}
