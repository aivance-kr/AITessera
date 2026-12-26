<?php

declare(strict_types=1);

namespace App\Service;

use App\Domain\UserRole;
use App\Repository\DemoRepositoryInterface;
use App\Repository\UserRepositoryInterface;
use App\Support\Config;
use App\Support\ConnectionInterface;
use App\Support\Password\PasswordHasher;
use App\Support\Queue\QueueInterface;
use Psr\Clock\ClockInterface;
use RuntimeException;
use Throwable;

/**
 * 데모 사이트의 계정 발급·폐기와 데이터 정리.
 *
 * 데모 운영자는 가상 회원의 정보도 고칠 수 있다. 그래서 폐기는 회원을 골라 지우지 않고
 * 전부 지운 뒤 가상 회원을 새로 넣는다. 방문자가 입력한 값이 다음 데모에 남지 않는다.
 *
 * @phpstan-type Account array{label: string, path: string, id: string, password: string, service: string}
 */
final readonly class DemoSiteService
{
    /** 회원을 전부 지우는 명령이라, 실수로 다른 DB 에 연결돼도 실행되지 않게 이름까지 확인한다. */
    private const string DEMO_DB = 'demo';

    private const string AFFILIATION = 'aivance';

    private const array QUEUES = [AuthService::LOGIN_EVENT_QUEUE, UserService::MAIL_QUEUE, LogService::LOG_QUEUE];

    /** 가상 회원: 이메일 앞부분, 이름, 회사, 소속, 회원구분, 이메일 인증, 활성 */
    private const array MEMBERS = [
        ['agency.hanbit', '한빛 대행사', '한빛상사(가상)', 'aivance', UserRole::Agency, true, true],
        ['agency.dasom', '다솜 대행사', '다솜기획(가상)', 'aivance', UserRole::Agency, true, false],
        ['member.garam', '김가람', null, 'aivance', UserRole::Member, true, true],
        ['member.naru', '이나루', '나루공방(가상)', 'aivance', UserRole::Member, true, true],
        ['member.maru', '박마루', null, 'aivance', UserRole::Member, false, true],
        ['member.sebyeok', '최새벽', null, 'aivance', UserRole::Member, true, false],
        ['member.aicura', '정하늘', null, 'aicura', UserRole::Member, true, true],
        ['member.aicreo', '오솔길', null, 'aicreo', UserRole::Member, true, true],
    ];

    public function __construct(
        private Config $config,
        private ConnectionInterface $db,
        private DemoRepositoryInterface $demo,
        private UserRepositoryInterface $users,
        private PasswordHasher $hasher,
        private QueueInterface $queue,
        private ClockInterface $clock,
    ) {
    }

    /** 회원이 하나도 없을 때만 가상 회원을 넣는다. 여러 번 실행해도 된다. */
    public function seed(): int
    {
        $this->assertDemo();
        if ($this->demo->countUsers() > 0) {
            return 0;
        }

        $this->db->transaction(fn () => $this->insertMembers());

        return count(self::MEMBERS);
    }

    /**
     * 모든 계정·세션·기록을 지우고 가상 회원만 다시 넣는다. 여러 번 실행해도 된다.
     *
     * @return int 지운 회원 수(가상 회원 포함)
     */
    public function revoke(): int
    {
        $this->assertDemo();

        // 큐를 먼저 비워야 워커가 남은 로그인 기록을 삭제 뒤에 다시 넣지 않는다.
        $this->purgeQueues();

        return $this->db->transaction(function (): int {
            $count = $this->demo->deleteAll();
            $this->insertMembers();

            return $count;
        });
    }

    /**
     * 이전 계정을 끊고 운영자 1명과 일반회원 1명을 새로 만든다. 비밀번호는 이 반환값에만 있다.
     *
     * @return list<Account>
     */
    public function issue(): array
    {
        $this->revoke();

        return $this->db->transaction(fn (): array => [
            $this->createAccount('운영자', '데모 운영자', UserRole::Operator),
            $this->createAccount('일반회원', '데모 회원', UserRole::Member),
        ]);
    }

    private function assertDemo(): void
    {
        if (!$this->config->demoMode || $this->config->dbName !== self::DEMO_DB) {
            throw new RuntimeException('데모 컨테이너에서만 실행할 수 있는 명령입니다.');
        }
    }

    /** 남은 작업에는 방문자의 이메일·IP 가 들어 있어 처리하지 않고 버린다. */
    private function purgeQueues(): void
    {
        try {
            foreach (self::QUEUES as $channel) {
                while ($this->queue->pop($channel) !== null) {
                    continue;
                }
            }
        } catch (Throwable $e) {
            // 데모 Redis 는 디스크에 남기지 않아 컨테이너와 함께 사라진다. 큐 때문에 계정 폐기를 멈추지 않는다.
            error_log('데모 큐를 비우지 못했습니다: ' . $e->getMessage());
        }
    }

    private function insertMembers(): void
    {
        // 가상 회원으로는 로그인할 일이 없다. 아무도 모르는 값의 해시를 함께 쓴다.
        $hash = $this->hasher->hash($this->secret());
        foreach (self::MEMBERS as $i => [$local, $name, $company, $affiliation, $role, $verified, $active]) {
            $now = $this->clock->now();
            $contact = sprintf('010-0000-%04d', $i + 1);
            $id = $this->users->create($local . '@demo.invalid', $hash, $affiliation, $name, $contact, $company, [], $now, $role);
            if ($verified) {
                $this->users->markEmailVerified($id, $now);
            }
            if (!$active) {
                $this->users->updateFields($id, ['is_active' => 0], $now);
            }
        }
    }

    /** @return Account */
    private function createAccount(string $label, string $name, UserRole $role): array
    {
        $email = 'demo-' . bin2hex(random_bytes(4)) . '@demo.invalid';
        $password = $this->secret();
        $now = $this->clock->now();
        $id = $this->users->create(
            $email,
            $this->hasher->hash($password),
            self::AFFILIATION,
            $name,
            '010-0000-0000',
            null,
            [],
            $now,
            $role,
        );
        $this->users->markEmailVerified($id, $now);

        return [
            'label' => $label,
            'path' => 'app/login',
            'id' => $email,
            'password' => $password,
            'service' => self::AFFILIATION,
        ];
    }

    /** 무작위 192비트. 끝의 고정 글자는 비밀번호 규칙(영문자·숫자·특수문자)을 항상 만족시키려고 붙인다. */
    private function secret(): string
    {
        return rtrim(strtr(base64_encode(random_bytes(24)), '+/', '-_'), '=') . '-a1';
    }
}
