<?php

declare(strict_types=1);

namespace Tests\Unit;

use App\Console\DemoCommand;
use App\Domain\JwtAlgorithm;
use App\Domain\PasswordPolicy;
use App\Domain\UserRole;
use App\Repository\DemoRepositoryInterface;
use App\Repository\UserRepositoryInterface;
use App\Service\AuthService;
use App\Service\DemoSiteService;
use App\Support\Config;
use App\Support\ConnectionInterface;
use App\Support\Password\InMemoryHashSemaphore;
use App\Support\Password\PasswordHasher;
use App\Support\Queue\InMemoryQueue;
use App\Support\Queue\QueueInterface;
use DateTimeImmutable;
use InvalidArgumentException;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;
use RuntimeException;
use Tests\Support\FixedClock;

final class DemoSiteServiceTest extends TestCase
{
    /** @var list<array<array-key, mixed>> */
    private array $created = [];

    /** @return iterable<string, array{bool, string}> */
    public static function notDemo(): iterable
    {
        yield '데모 모드 꺼짐' => [false, 'demo'];
        yield '데모 DB 아님' => [true, 'aitessera'];
    }

    #[DataProvider('notDemo')]
    public function testEveryCommandRefusesOutsideDemo(bool $demoMode, string $dbName): void
    {
        $demo = $this->createMock(DemoRepositoryInterface::class);
        $demo->expects(self::never())->method('deleteAll');
        $command = $this->command($demo, $demoMode, $dbName);

        foreach ([['demo:seed', ''], ['demo:sanitize', ''], ['demo:account', 'issue'], ['demo:account', 'revoke']] as [$name, $action]) {
            try {
                $command->run($name, $action);
                self::fail("{$name} {$action} 이 실행됐다");
            } catch (RuntimeException $e) {
                self::assertStringContainsString('데모 컨테이너에서만', $e->getMessage());
            }
        }
        self::assertSame([], $this->created);
    }

    public function testIssueRevokesFirstAndPrintsNewAccounts(): void
    {
        $demo = $this->createMock(DemoRepositoryInterface::class);
        $demo->expects(self::exactly(2))->method('deleteAll')->willReturn(3);
        $command = $this->command($demo);

        $first = $command->run('demo:account', 'issue');
        $second = $command->run('demo:account', 'issue');

        self::assertStringContainsString("[운영자]\n로그인: https://demo.test/app/login\n서비스: aivance\n아이디: demo-", $first);
        self::assertStringContainsString('[일반회원]', $first);
        preg_match_all('/^비밀번호: (\S+)$/m', $first . "\n" . $second, $m);
        self::assertCount(4, array_unique($m[1]));
        foreach ($m[1] as $password) {
            self::assertTrue(PasswordPolicy::validator()->isValid($password));
        }

        $operators = array_filter($this->created, static fn (array $row): bool => $row[8] === UserRole::Operator);
        self::assertCount(2, $operators);
    }

    public function testRevokeDropsQueuedVisitorData(): void
    {
        $queue = new InMemoryQueue();
        $queue->push(AuthService::LOGIN_EVENT_QUEUE, ['ip' => '203.0.113.1']);

        $this->command($this->createStub(DemoRepositoryInterface::class), queue: $queue)->run('demo:account', 'revoke');

        self::assertNull($queue->pop(AuthService::LOGIN_EVENT_QUEUE));
    }

    public function testRevokeStillDeletesWhenQueueIsDown(): void
    {
        $queue = $this->createStub(QueueInterface::class);
        $queue->method('pop')->willThrowException(new RuntimeException('redis down'));
        $demo = $this->createMock(DemoRepositoryInterface::class);
        $demo->expects(self::once())->method('deleteAll')->willReturn(1);

        $previous = (string) ini_set('error_log', '/dev/null');

        try {
            $this->command($demo, queue: $queue)->run('demo:account', 'revoke');
        } finally {
            ini_set('error_log', $previous);
        }
    }

    public function testSeedAddsFictionalMembersOnlyWhenEmpty(): void
    {
        $demo = $this->createStub(DemoRepositoryInterface::class);
        $demo->method('countUsers')->willReturnOnConsecutiveCalls(0, 8);
        $command = $this->command($demo);

        $command->run('demo:seed', '');
        $count = count($this->created);
        $command->run('demo:seed', '');

        self::assertGreaterThan(0, $count);
        self::assertCount($count, $this->created);
        foreach ($this->created as $row) {
            self::assertIsString($row[0]);
            self::assertStringEndsWith('@demo.invalid', $row[0]);
        }
    }

    public function testUnknownActionIsRejected(): void
    {
        $this->expectException(InvalidArgumentException::class);
        $this->command($this->createStub(DemoRepositoryInterface::class))->run('demo:account', '');
    }

    private function command(
        DemoRepositoryInterface $demo,
        bool $demoMode = true,
        string $dbName = 'demo',
        ?QueueInterface $queue = null,
    ): DemoCommand {
        $config = new Config(
            appEnv: 'testing',
            appDebug: false,
            dbHost: '',
            dbPort: 3306,
            dbName: $dbName,
            dbUser: '',
            dbPass: '',
            redisHost: '',
            redisPort: 6379,
            jwtSecret: str_repeat('x', 32),
            jwtAlgo: JwtAlgorithm::HS256,
            jwtAccessTtl: 900,
            jwtRefreshTtl: 3600,
            emailVerifyTtl: 3600,
            appBaseUrl: 'https://demo.test/',
            demoMode: $demoMode,
        );
        $db = $this->createStub(ConnectionInterface::class);
        $db->method('transaction')->willReturnCallback(static fn (callable $work): mixed => $work());
        $users = $this->createStub(UserRepositoryInterface::class);
        $users->method('create')->willReturnCallback(function (mixed ...$args): int {
            $this->created[] = $args;

            return count($this->created);
        });

        return new DemoCommand(new DemoSiteService(
            $config,
            $db,
            $demo,
            $users,
            new PasswordHasher(new InMemoryHashSemaphore(1)),
            $queue ?? new InMemoryQueue(),
            new FixedClock(new DateTimeImmutable('2026-01-01 00:00:00')),
        ), $config);
    }
}
